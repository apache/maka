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

const FALLBACK_TICK_DELAY_MS = 60_000;
const MS_PER_MINUTE = 60_000;
const MS_PER_HOUR = 60 * MS_PER_MINUTE;
const MAX_DATE_MS = 8.64e15;

// Dense 15m probes in the first 3 hours catch narrow backward-midnight DST windows
// (e.g. America/Goose_Bay 00:01 -> 23:01, Antarctica/Casey 02:00 -> 23:00);
// hourly probes up to 30h cover 27h civil days.
const DAY_CHANGE_PROBES_MS: readonly number[] = [
  1 * MS_PER_MINUTE,
  15 * MS_PER_MINUTE,
  30 * MS_PER_MINUTE,
  45 * MS_PER_MINUTE,
  60 * MS_PER_MINUTE,
  75 * MS_PER_MINUTE,
  90 * MS_PER_MINUTE,
  105 * MS_PER_MINUTE,
  120 * MS_PER_MINUTE,
  135 * MS_PER_MINUTE,
  150 * MS_PER_MINUTE,
  165 * MS_PER_MINUTE,
  180 * MS_PER_MINUTE,
  ...Array.from({ length: 27 }, (_, index) => (index + 4) * MS_PER_HOUR),
];

export type MessageHourCycle = 'h11' | 'h12' | 'h23' | 'h24';

export interface MessageTimeFormatOptions {
  readonly locale?: string;
  readonly timeZone?: string;
  readonly hourCycle?: MessageHourCycle;
}

export interface DayDividerLabel {
  readonly short: string | null;
  readonly long: string;
}

interface MessageTimeFormatters {
  readonly cacheKey: string;
  readonly timeOnly: Intl.DateTimeFormat;
  readonly sameYear: Intl.DateTimeFormat;
  readonly withYear: Intl.DateTimeFormat;
  readonly full: Intl.DateTimeFormat;
  readonly dividerDateSameYear: Intl.DateTimeFormat;
  readonly dividerDateWithYear: Intl.DateTimeFormat;
  readonly weekday: Intl.DateTimeFormat;
}

let cachedFormatters: MessageTimeFormatters | null = null;
let cachedDayKeyZone: string | null = null;
let cachedDayKeyFormatter: Intl.DateTimeFormat | null = null;
let cachedRefAt = Number.NaN;
let cachedRefZone = '';
let cachedRefKey = '';

export function isValidMessageTimestamp(at: unknown): at is number {
  return typeof at === 'number' && Number.isFinite(at) && Math.abs(at) <= MAX_DATE_MS;
}

function zoneCacheKey(timeZone?: string): string {
  if (timeZone) return timeZone;
  const envTz = (globalThis as { process?: { env?: { TZ?: string } } }).process?.env?.TZ;
  return envTz ? `env:${envTz}` : '';
}

function formattersFor(options: MessageTimeFormatOptions): MessageTimeFormatters {
  const cacheKey = `${options.locale ?? ''}\0${zoneCacheKey(options.timeZone)}\0${options.hourCycle ?? ''}`;
  if (cachedFormatters && cachedFormatters.cacheKey === cacheKey) {
    return cachedFormatters;
  }
  const tag = options.locale || undefined;
  const tz = options.timeZone ? { timeZone: options.timeZone } : {};
  const hc = options.hourCycle ? { hourCycle: options.hourCycle } : {};
  cachedFormatters = {
    cacheKey,
    timeOnly: new Intl.DateTimeFormat(tag, { hour: '2-digit', minute: '2-digit', ...hc, ...tz }),
    sameYear: new Intl.DateTimeFormat(tag, {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      ...hc,
      ...tz,
    }),
    withYear: new Intl.DateTimeFormat(tag, {
      year: 'numeric',
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      ...hc,
      ...tz,
    }),
    full: new Intl.DateTimeFormat(tag, {
      dateStyle: 'medium',
      timeStyle: 'short',
      ...hc,
      ...tz,
    }),
    dividerDateSameYear: new Intl.DateTimeFormat(tag, {
      month: 'short',
      day: 'numeric',
      ...tz,
    }),
    dividerDateWithYear: new Intl.DateTimeFormat(tag, {
      year: 'numeric',
      month: 'short',
      day: 'numeric',
      ...tz,
    }),
    weekday: new Intl.DateTimeFormat(tag, { weekday: 'long', ...tz }),
  };
  return cachedFormatters;
}

function dayKeyFormatterFor(timeZone?: string): Intl.DateTimeFormat {
  const key = zoneCacheKey(timeZone);
  if (cachedDayKeyFormatter && cachedDayKeyZone === key) {
    return cachedDayKeyFormatter;
  }
  cachedDayKeyZone = key;
  // en-CA formats YYYY-MM-DD in both V8 and nsh-js without allocating formatToParts arrays.
  cachedDayKeyFormatter = new Intl.DateTimeFormat('en-CA', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    ...(timeZone ? { timeZone } : {}),
  });
  return cachedDayKeyFormatter;
}

export function calendarDayKey(at: number, timeZone?: string): string {
  if (!isValidMessageTimestamp(at)) return '';
  return dayKeyFormatterFor(timeZone).format(at);
}

function referenceDayKey(now: number, timeZone?: string): string {
  const key = zoneCacheKey(timeZone);
  if (cachedRefAt === now && cachedRefZone === key) {
    return cachedRefKey;
  }
  cachedRefAt = now;
  cachedRefZone = key;
  cachedRefKey = calendarDayKey(now, timeZone);
  return cachedRefKey;
}

function yearPrefix(dayKey: string): string {
  const sep = dayKey.indexOf('-', 1);
  return sep === -1 ? dayKey : dayKey.slice(0, sep);
}

export function nextDayTickDelay(now: number, timeZone?: string): number {
  const startKey = calendarDayKey(now, timeZone);
  const quarterMs = 15 * MS_PER_MINUTE;
  // Align to the next 15-minute UTC boundary (and +1m) so brief midnight DST windows
  // such as America/Goose_Bay (03:00Z -> 03:01Z) are never stepped over.
  const nextQuarter = Math.floor(now / quarterMs + 1) * quarterMs;
  const probes = [
    nextQuarter,
    nextQuarter + MS_PER_MINUTE,
    ...DAY_CHANGE_PROBES_MS.map((offset) => now + offset),
  ].sort((a, b) => a - b);
  let low = now;
  for (const high of probes) {
    if (high <= low) continue;
    if (calendarDayKey(high, timeZone) !== startKey) {
      let left = low;
      let right = high;
      while (right - left > 1) {
        const mid = left + Math.floor((right - left) / 2);
        if (calendarDayKey(mid, timeZone) === startKey) left = mid;
        else right = mid;
      }
      return Math.max(1, right - now);
    }
    low = high;
  }
  return FALLBACK_TICK_DELAY_MS;
}

export function formatMessageTime(
  at: number,
  now: number,
  options: MessageTimeFormatOptions = {},
): string {
  if (!isValidMessageTimestamp(at)) return '';
  if (at === now) return formattersFor(options).timeOnly.format(at);
  const targetKey = calendarDayKey(at, options.timeZone);
  const refKey = referenceDayKey(now, options.timeZone);
  const formatters = formattersFor(options);
  if (targetKey === refKey) {
    return formatters.timeOnly.format(at);
  }
  if (yearPrefix(targetKey) === yearPrefix(refKey)) {
    return formatters.sameYear.format(at);
  }
  return formatters.withYear.format(at);
}

export function formatMessageDateTime(at: number, options: MessageTimeFormatOptions = {}): string {
  if (!isValidMessageTimestamp(at)) return '';
  return formattersFor(options).full.format(at);
}

export function formatDayDividerLabel(
  at: number,
  now: number,
  options: MessageTimeFormatOptions = {},
): DayDividerLabel {
  if (!isValidMessageTimestamp(at)) return { short: null, long: '' };
  const targetKey = calendarDayKey(at, options.timeZone);
  const refKey = referenceDayKey(now, options.timeZone);
  const formatters = formattersFor(options);
  const time = formatters.timeOnly.format(at);
  const sameDay = targetKey === refKey;
  const sameYear = sameDay || yearPrefix(targetKey) === yearPrefix(refKey);
  const dateText = (
    sameYear ? formatters.dividerDateSameYear : formatters.dividerDateWithYear
  ).format(at);
  const weekday = formatters.weekday.format(at);
  return {
    short: sameDay ? time : null,
    long: `${dateText} ${weekday} ${time}`,
  };
}
