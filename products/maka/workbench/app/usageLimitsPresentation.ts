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

import type { UsageResult } from './usageLimitsReading.ts';

export type UsageLimit = Extract<UsageResult, { kind: 'ready' }>['limits'][number];
export type UsagePeriod = NonNullable<Extract<UsageLimit, { kind: 'window' }>['period']>;
export type UsageTone = 'normal' | 'warning' | 'danger';
export type UsageLayoutMode = 'table' | 'compact' | 'terminal';

export const MINUTE_SECONDS = 60;
export const HOUR_SECONDS = 3_600;
export const DAY_SECONDS = 86_400;
export const WEEK_SECONDS = 7 * DAY_SECONDS;
export const USAGE_BAR_MAX_WIDTH = 180;

const defaultBalanceFormat = (value: number) => String(Math.round(value * 100) / 100);

export function remainingShare(usedPercent: number): number {
  return Math.max(0, Math.min(100, 100 - usedPercent));
}

export function usageSeverity(usedPercent: number): UsageTone {
  return usedPercent >= 95 ? 'danger' : usedPercent >= 80 ? 'warning' : 'normal';
}

/** Places a currency symbol after any leading negative sign from `formatNumber`. */
export function formatCurrencySymbol(
  symbol: string,
  amount: number,
  formatNumber: (value: number) => string = defaultBalanceFormat,
): string {
  const formatted = formatNumber(amount);
  const absFormatted = formatNumber(Math.abs(amount));
  if (formatted.endsWith(absFormatted) && formatted.length > absFormatted.length) {
    return `${formatted.slice(0, formatted.length - absFormatted.length)}${symbol}${absFormatted}`;
  }
  return `${symbol}${formatted}`;
}

export function formatUsageBalance(
  amount: number,
  unit: string | null | undefined,
  formatNumber: (value: number) => string = defaultBalanceFormat,
): string {
  const trimmed = unit?.trim() ?? '';
  if (trimmed === '$' || trimmed === '€' || trimmed === '£' || trimmed === '¥') {
    return formatCurrencySymbol(trimmed, amount, formatNumber);
  }
  return [formatNumber(amount), trimmed].filter(Boolean).join(' ');
}

function periodLengthSeconds(period: UsagePeriod, resetsAtSeconds: number): number {
  if (period.kind === 'duration') return period.seconds;
  const end = new Date(resetsAtSeconds * 1000);
  const year = end.getUTCFullYear();
  const month = end.getUTCMonth() - 1;
  const day = Math.min(end.getUTCDate(), new Date(Date.UTC(year, month + 1, 0)).getUTCDate());
  const startMs = Date.UTC(
    year,
    month,
    day,
    end.getUTCHours(),
    end.getUTCMinutes(),
    end.getUTCSeconds(),
  );
  return (resetsAtSeconds * 1000 - startMs) / 1000;
}

/** Remaining share (0..100) strictly inside the window's duration, or null when out of range/at edges. */
export function paceRemainingPercent(
  period: UsagePeriod | null | undefined,
  resetsAtSeconds: number | null | undefined,
  nowMs: number,
): number | null {
  if (!period || resetsAtSeconds == null) return null;
  const totalSeconds = periodLengthSeconds(period, resetsAtSeconds);
  const left = resetsAtSeconds - nowMs / 1000;
  return left > 0 && left < totalSeconds ? (left / totalSeconds) * 100 : null;
}

export type RelativeReset =
  | { kind: 'soon' }
  | { kind: 'minutes'; minutes: number }
  | { kind: 'hours'; hours: number; minutes: number }
  | { kind: 'days'; days: number; hours: number }
  | { kind: 'date'; timestampMs: number };

/** Structured relative countdown up to 7 days, falling back to a short date beyond 7 days. */
export function describeRelativeReset(resetsAtSeconds: number, nowMs: number): RelativeReset {
  const diff = resetsAtSeconds - nowMs / 1000;
  if (diff <= 0) return { kind: 'soon' };
  if (diff > WEEK_SECONDS) return { kind: 'date', timestampMs: resetsAtSeconds * 1000 };
  if (diff < DAY_SECONDS) {
    const totalMinutes = Math.max(1, Math.round(diff / MINUTE_SECONDS));
    if (totalMinutes < 60) return { kind: 'minutes', minutes: totalMinutes };
    if (totalMinutes < 24 * 60) {
      return { kind: 'hours', hours: Math.floor(totalMinutes / 60), minutes: totalMinutes % 60 };
    }
    return { kind: 'days', days: 1, hours: 0 };
  }
  const totalHours = Math.round(diff / HOUR_SECONDS);
  return {
    kind: 'days',
    days: Math.floor(totalHours / 24),
    hours: totalHours % 24,
  };
}

/** True when at least one window has an active relative countdown within the 7-day horizon. */
export function needsCountdownTick(limits: readonly UsageLimit[], nowMs: number): boolean {
  return limits.some((limit) => {
    if (limit.kind !== 'window' || limit.resetsAt == null) return false;
    const diff = limit.resetsAt - nowMs / 1000;
    return diff > 0 && diff <= WEEK_SECONDS;
  });
}

/** Omits a compact sub-header only when a single-row group duplicates its own period label. */
export function compactGroupHeading(
  groupHeading: string | null,
  singletonGroup: boolean,
  periodText: string,
): string | null {
  if (!groupHeading) return null;
  if (singletonGroup && groupHeading.toLowerCase() === periodText.toLowerCase()) return null;
  return groupHeading;
}

export type UsageRowLayout =
  | {
      kind: 'summary';
      key: string;
      limit: Extract<UsageLimit, { kind: 'balance' | 'unlimited' }>;
    }
  | {
      kind: 'window';
      key: string;
      limit: Extract<UsageLimit, { kind: 'window' }>;
      paired: boolean;
      /** First row of a grouped label (null on continuation or unpaired rows). */
      groupHeading: string | null;
      singletonGroup: boolean;
      inlineGroup: boolean;
      labelSpan: 1 | 2;
    }
  | {
      kind: 'disabled';
      key: string;
      limit: Extract<UsageLimit, { kind: 'disabled' }>;
      paired: boolean;
      groupHeading: string | null;
      singletonGroup: boolean;
      inlineGroup: boolean;
      labelSpan: 1 | 2;
      disabledSpan: number;
    };

export interface UsageTableLayout {
  mode: UsageLayoutMode;
  hasWindow: boolean;
  hasPeriodColumn: boolean;
  hasResetColumn: boolean;
  groupedInline: boolean;
  columns: readonly string[];
  gridTemplateColumns: string;
  disabledSpan: number;
  rows: UsageRowLayout[];
}

function buildTableColumns(
  mode: UsageLayoutMode,
  hasWindow: boolean,
  hasPeriodColumn: boolean,
  hasResetColumn: boolean,
): string[] {
  if (mode === 'terminal') {
    const count = hasWindow
      ? (hasPeriodColumn ? 2 : 1) + 1 + (hasResetColumn ? 1 : 0)
      : hasPeriodColumn
        ? 3
        : 2;
    return Array<string>(count).fill('max-content');
  }
  const groupedInline = mode !== 'compact' && hasPeriodColumn;
  if (!hasWindow) {
    return groupedInline
      ? ['max-content', 'max-content', 'minmax(48px, 1fr)']
      : ['minmax(0, 1fr)', 'max-content'];
  }
  const bar = mode === 'compact' ? 'minmax(48px, 1fr)' : `minmax(48px, ${USAGE_BAR_MAX_WIDTH}px)`;
  const tracks = groupedInline
    ? ['max-content', 'max-content', bar, 'max-content']
    : ['max-content', bar, 'max-content'];
  if (hasResetColumn) tracks.push('max-content');
  return tracks;
}

/** Computes grid tracks, spans, and consecutive group-name deduplication for a list of limits. */
export function describeUsageLayout(
  limits: readonly UsageLimit[],
  mode: UsageLayoutMode = 'table',
): UsageTableLayout {
  let hasWindow = false;
  let hasPeriodColumn = false;
  let hasResetColumn = false;
  let previousGroup: string | null = null;
  let groupStartIndex = -1;

  type DraftRow =
    | {
        kind: 'summary';
        key: string;
        limit: Extract<UsageLimit, { kind: 'balance' | 'unlimited' }>;
      }
    | {
        kind: 'window';
        key: string;
        limit: Extract<UsageLimit, { kind: 'window' }>;
        paired: boolean;
        groupHeading: string | null;
        singletonGroup: boolean;
      }
    | {
        kind: 'disabled';
        key: string;
        limit: Extract<UsageLimit, { kind: 'disabled' }>;
        paired: boolean;
        groupHeading: string | null;
        singletonGroup: boolean;
      };

  const drafts: DraftRow[] = [];

  for (let index = 0; index < limits.length; index++) {
    const limit = limits[index]!;
    if (limit.kind === 'balance' || limit.kind === 'unlimited') {
      previousGroup = null;
      groupStartIndex = -1;
      drafts.push({ kind: 'summary', key: `${index}:${limit.kind}`, limit });
      continue;
    }
    if (limit.kind === 'window') {
      hasWindow = true;
      if (limit.resetsAt != null) hasResetColumn = true;
    }
    const label = limit.label ?? '';
    const paired = Boolean(label && limit.period);
    if (paired) hasPeriodColumn = true;
    const isNewGroup = paired && previousGroup !== label;
    if (paired && !isNewGroup && groupStartIndex >= 0) {
      const starter = drafts[groupStartIndex]!;
      if (starter.kind !== 'summary') starter.singletonGroup = false;
    }
    const groupHeading = isNewGroup ? label : null;
    previousGroup = paired ? label : null;
    if (isNewGroup) {
      groupStartIndex = drafts.length;
    } else if (!paired) {
      groupStartIndex = -1;
    }
    const key = `${index}:${limit.kind}:${paired ? (groupHeading ? 'g' : 'c') : 's'}`;
    if (limit.kind === 'window') {
      drafts.push({
        kind: 'window',
        key,
        limit,
        paired,
        groupHeading,
        singletonGroup: isNewGroup,
      });
    } else {
      drafts.push({
        kind: 'disabled',
        key,
        limit,
        paired,
        groupHeading,
        singletonGroup: isNewGroup,
      });
    }
  }

  const groupedInline = mode !== 'compact' && hasPeriodColumn;
  const columns = buildTableColumns(mode, hasWindow, hasPeriodColumn, hasResetColumn);
  const disabledSpan = Math.max(
    1,
    (hasWindow ? (mode === 'terminal' ? 1 : 2) : 0) + (hasResetColumn ? 1 : 0),
  );

  const rows: UsageRowLayout[] = drafts.map((draft) => {
    if (draft.kind === 'summary') return draft;
    const inlineGroup = groupedInline && draft.paired;
    const labelSpan: 1 | 2 = !inlineGroup && groupedInline ? 2 : 1;
    if (draft.kind === 'window') {
      return { ...draft, inlineGroup, labelSpan };
    }
    return { ...draft, inlineGroup, labelSpan, disabledSpan };
  });

  return {
    mode,
    hasWindow,
    hasPeriodColumn,
    hasResetColumn,
    groupedInline,
    columns,
    gridTemplateColumns: columns.join(' '),
    disabledSpan,
    rows,
  };
}
