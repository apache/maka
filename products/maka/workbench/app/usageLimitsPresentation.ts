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

export const WEEK_SECONDS = 7 * 86_400;
const DAY_SECONDS = 86_400;
const HOUR_SECONDS = 3_600;
const MINUTE_SECONDS = 60;

export function remainingShare(usedPercent: number): number {
  return Math.max(0, Math.min(100, 100 - usedPercent));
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
  return {
    kind: 'days',
    days: Math.floor(diff / DAY_SECONDS),
    hours: Math.floor((diff % DAY_SECONDS) / HOUR_SECONDS),
  };
}

export interface UsageRowLayout {
  limit: UsageLimit;
  key: string;
  /** First row of a grouped label (null on continuation or unpaired rows). */
  groupHeading: string | null;
  paired: boolean;
}

export interface UsageTableLayout {
  hasWindow: boolean;
  hasPeriodColumn: boolean;
  hasResetColumn: boolean;
  rows: UsageRowLayout[];
}

/** Computes table column presence and consecutive group-name deduplication for a list of limits. */
export function describeUsageLayout(limits: readonly UsageLimit[]): UsageTableLayout {
  let hasWindow = false;
  let hasPeriodColumn = false;
  let hasResetColumn = false;
  let previousGroup: string | null = null;
  const rows: UsageRowLayout[] = [];

  for (let index = 0; index < limits.length; index++) {
    const limit = limits[index]!;
    if (limit.kind === 'balance' || limit.kind === 'unlimited') {
      previousGroup = null;
      rows.push({ limit, key: `${index}:${limit.kind}`, groupHeading: null, paired: false });
      continue;
    }
    if (limit.kind === 'window') {
      hasWindow = true;
      if (limit.resetsAt != null) hasResetColumn = true;
    }
    const label = limit.label ?? '';
    const paired = Boolean(label && limit.period);
    if (paired) hasPeriodColumn = true;
    const groupHeading = paired && previousGroup !== label ? label : null;
    previousGroup = paired ? label : null;
    rows.push({
      limit,
      key: `${index}:${limit.kind}:${paired ? (groupHeading ? 'g' : 'c') : 's'}`,
      groupHeading,
      paired,
    });
  }

  return { hasWindow, hasPeriodColumn, hasResetColumn, rows };
}
