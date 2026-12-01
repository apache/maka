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
export type UsageLayoutMode = 'table' | 'compact';

export const MINUTE_SECONDS = 60;
export const HOUR_SECONDS = 3_600;
export const DAY_SECONDS = 86_400;
export const WEEK_SECONDS = 7 * DAY_SECONDS;
export const USAGE_BAR_MAX_WIDTH = 180;

const defaultBalanceFormat = (v: number) => String(Math.round(v * 100) / 100);

export const remainingShare = (usedPercent: number) =>
  Math.max(0, Math.min(100, 100 - usedPercent));
export const usageSeverity = (usedPercent: number): UsageTone =>
  usedPercent >= 95 ? 'danger' : usedPercent >= 80 ? 'warning' : 'normal';

export const formatBalanceNumber = (amount: number, formatNumber: (v: number) => string) => {
  const abs = formatNumber(Math.abs(amount));
  return abs === formatNumber(0) ? abs : formatNumber(amount);
};

/** Places a currency symbol after any leading negative sign from `formatNumber`. */
export function formatCurrencySymbol(
  symbol: string,
  amount: number,
  formatNumber: (v: number) => string,
) {
  const abs = formatNumber(Math.abs(amount));
  if (abs === formatNumber(0)) return `${symbol}${abs}`;
  const formatted = formatNumber(amount);
  return formatted.endsWith(abs) && formatted.length > abs.length
    ? `${formatted.slice(0, formatted.length - abs.length)}${symbol}${abs}`
    : `${symbol}${formatted}`;
}

export function formatUsageBalance(
  amount: number,
  unit: string | null | undefined,
  formatNumber: (v: number) => string = defaultBalanceFormat,
) {
  const trimmed = unit?.trim() ?? '';
  if (trimmed === '$' || trimmed === '€' || trimmed === '£' || trimmed === '¥') {
    return formatCurrencySymbol(trimmed, amount, formatNumber);
  }
  return [formatBalanceNumber(amount, formatNumber), trimmed].filter(Boolean).join(' ');
}

/** Compact locale-neutral countdown up to 7 days (`1m`, `2h 15m`, `3d`), `'soon'` at/past reset, or `null` beyond 7 days. */
export function formatRelativeReset(
  resetsAtSeconds: number,
  nowMs: number,
): string | 'soon' | null {
  const diff = resetsAtSeconds - nowMs / 1000;
  if (diff <= 0) return 'soon';
  if (diff > WEEK_SECONDS) return null;
  if (diff < DAY_SECONDS) {
    const mins = Math.max(1, Math.round(diff / MINUTE_SECONDS));
    if (mins < 60) return `${mins}m`;
    if (mins < 24 * 60) {
      const h = Math.floor(mins / 60);
      const m = mins % 60;
      return m === 0 ? `${h}h` : `${h}h ${m}m`;
    }
    return '1d';
  }
  const hours = Math.round(diff / HOUR_SECONDS);
  const d = Math.floor(hours / 24);
  const h = hours % 24;
  return h === 0 ? `${d}d` : `${d}d ${h}h`;
}

type UsageRowLayout =
  | { kind: 'summary'; limit: Extract<UsageLimit, { kind: 'balance' | 'unlimited' }> }
  | {
      kind: 'metric';
      limit: Extract<UsageLimit, { kind: 'window' | 'disabled' }>;
      group: 'head' | 'continuation' | null;
    };

const pairedLabel = (l: UsageLimit | undefined) =>
  l && (l.kind === 'window' || l.kind === 'disabled') && l.label && l.period ? l.label : null;

/** Computes desktop grid tracks, spans, and consecutive group deduplication. */
export function describeUsageLayout(
  limits: readonly UsageLimit[],
  mode: UsageLayoutMode,
  periodLabel: (period: UsagePeriod) => string,
) {
  let hasWindow = false;
  let hasResetColumn = false;
  const rows: UsageRowLayout[] = limits.map((limit, i) => {
    if (limit.kind === 'balance' || limit.kind === 'unlimited') return { kind: 'summary', limit };
    if (limit.kind === 'window') {
      hasWindow = true;
      if (limit.resetsAt != null) hasResetColumn = true;
    }
    const label = pairedLabel(limit);
    if (!label) return { kind: 'metric', limit, group: null };
    const samePrev = pairedLabel(limits[i - 1]) === label;
    const sameNext = pairedLabel(limits[i + 1]) === label;
    const group =
      !samePrev && !sameNext && label.toLowerCase() === periodLabel(limit.period!).toLowerCase()
        ? null
        : samePrev
          ? 'continuation'
          : 'head';
    return { kind: 'metric', limit, group };
  });

  const groupedInline =
    mode === 'table' && rows.some((r) => r.kind === 'metric' && r.group !== null);
  const bar = mode === 'compact' ? 'minmax(48px, 1fr)' : `minmax(48px, ${USAGE_BAR_MAX_WIDTH}px)`;
  const columns = !hasWindow
    ? groupedInline
      ? ['minmax(0, max-content)', 'max-content', 'minmax(max-content, 1fr)']
      : ['minmax(0, 1fr)', 'max-content']
    : [
        ...(groupedInline ? ['minmax(0, max-content)', 'max-content'] : ['minmax(0, max-content)']),
        bar,
        'max-content',
        ...(hasResetColumn ? ['max-content'] : []),
      ];
  return {
    hasWindow,
    hasResetColumn,
    groupedInline,
    gridTemplateColumns: columns.join(' '),
    disabledSpan: columns.length - (groupedInline ? 2 : 1),
    rows,
  };
}
