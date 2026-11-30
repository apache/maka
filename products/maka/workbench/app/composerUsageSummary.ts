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
  DAY_SECONDS,
  formatCurrencySymbol,
  formatUsageBalance,
  HOUR_SECONDS,
  MINUTE_SECONDS,
  remainingShare,
  usageSeverity,
  type UsageLimit as UsageLimitEntry,
  type UsagePeriod,
  type UsageTone,
} from './usageLimitsPresentation.ts';

export { usageSeverity, type UsageLimitEntry, type UsageTone };

export type ComposerUsageSummary =
  | {
      kind: 'window';
      limit: Extract<UsageLimitEntry, { kind: 'window' }>;
      shortWindow: string;
      remainingPercent: number;
      tone: UsageTone;
    }
  | {
      kind: 'balance';
      limit: Extract<UsageLimitEntry, { kind: 'balance' }>;
      text: string;
      compactText: string;
    };

export function remainingPercent(usedPercent: number): number {
  return Math.round(remainingShare(usedPercent));
}

export function shortUsagePeriod(period: UsagePeriod | null | undefined): string {
  if (!period) return '';
  if (period.kind === 'monthly') return '1m';
  const seconds = period.seconds;
  if (seconds <= 0) return '';
  if (seconds % DAY_SECONDS === 0) return `${seconds / DAY_SECONDS}d`;
  if (seconds % HOUR_SECONDS === 0) return `${seconds / HOUR_SECONDS}h`;
  if (seconds % MINUTE_SECONDS === 0) return `${seconds / MINUTE_SECONDS}m`;
  return `${seconds}s`;
}

export function summarizeComposerUsage(
  limits: readonly UsageLimitEntry[],
  formatNumber: (value: number) => string = (value) => String(Math.round(value * 100) / 100),
  model: string | null = null,
): ComposerUsageSummary | null {
  const all = limits.filter(
    (entry): entry is Extract<UsageLimitEntry, { kind: 'window' }> => entry.kind === 'window',
  );
  const applicable = all.filter(
    (entry) =>
      !entry.models?.length ||
      (model !== null &&
        entry.models.some((name) => model === name || model.startsWith(`${name} (`))),
  );
  const windows = applicable.length ? applicable : all;
  if (windows.length) {
    let hottest = windows[0]!;
    for (let i = 1; i < windows.length; i++) {
      if (windows[i]!.usedPercent > hottest.usedPercent) hottest = windows[i]!;
    }
    return {
      kind: 'window',
      limit: hottest,
      shortWindow: shortUsagePeriod(hottest.period),
      remainingPercent: remainingPercent(hottest.usedPercent),
      tone: usageSeverity(hottest.usedPercent),
    };
  }
  const balance = limits.find(
    (entry): entry is Extract<UsageLimitEntry, { kind: 'balance' }> => entry.kind === 'balance',
  );
  if (balance) {
    const text = formatUsageBalance(balance.amount, balance.unit, formatNumber);
    const compactText = formatCompactBalance(
      balance.amount,
      balance.unit ?? undefined,
      formatNumber,
    );
    return { kind: 'balance', limit: balance, text, compactText };
  }
  return null;
}

const COMPACT_CURRENCY_SYMBOLS: Record<string, string> = {
  $: '$',
  '€': '€',
  '£': '£',
  '¥': '¥',
  USD: '$',
  EUR: '€',
  GBP: '£',
  CNY: '¥',
  RMB: '¥',
  JPY: '¥',
};

function formatCompactBalance(
  amount: number,
  unit: string | undefined,
  formatNumber: (value: number) => string = (value) => String(Math.round(value * 100) / 100),
): string {
  const trimmed = unit?.trim() ?? '';
  const value = Math.abs(amount) >= 10 ? Math.sign(amount) * Math.round(Math.abs(amount)) : amount;
  const symbol =
    COMPACT_CURRENCY_SYMBOLS[trimmed.toUpperCase()] ?? COMPACT_CURRENCY_SYMBOLS[trimmed];
  if (symbol) return formatCurrencySymbol(symbol, value, formatNumber);
  return [formatNumber(value), trimmed].filter(Boolean).join(' ');
}
