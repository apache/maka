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

import assert from 'node:assert/strict';
import test from 'node:test';
import {
  describeUsageLayout,
  formatRelativeReset,
  formatUsageBalance,
  remainingShare,
  TABLE_GRID_COLUMNS,
  usageSeverity,
  WEEK_SECONDS,
} from '../app/usageLimitsPresentation.ts';

const FIVE_H = { kind: 'duration', seconds: 5 * 3_600 };
const WEEKLY = { kind: 'duration', seconds: WEEK_SECONDS };
const periodLabel = (p) =>
  p.kind === 'monthly' ? 'Monthly' : p.seconds === WEEK_SECONDS ? 'Weekly' : '5 hr';

test('describeUsageLayout deduplicates groups and collapses redundant singletons', () => {
  const layout = describeUsageLayout(
    [
      { kind: 'window', label: 'Gemini', period: FIVE_H, usedPercent: 12, resetsAt: 1000 },
      { kind: 'window', label: 'Gemini', period: WEEKLY, usedPercent: 80, resetsAt: 2000 },
      { kind: 'balance', label: 'Credits', amount: 0, unit: 'USD' },
      { kind: 'window', label: 'Gemini', period: FIVE_H, usedPercent: 10 },
      { kind: 'window', label: 'Weekly', period: FIVE_H, usedPercent: 15 },
      { kind: 'window', label: 'Weekly', period: WEEKLY, usedPercent: 45 },
    ],
    'table',
    periodLabel,
  );
  assert.deepEqual(
    layout.rows.map((r) => (r.kind === 'summary' ? 'summary' : r.group)),
    ['head', 'continuation', 'summary', 'head', 'head', 'continuation'],
  );

  const single = describeUsageLayout(
    [{ kind: 'window', label: 'weekly', period: WEEKLY, usedPercent: 20 }],
    'table',
    periodLabel,
  );
  const balanceOnly = describeUsageLayout(
    [{ kind: 'balance', label: 'Credits', amount: 5, unit: '$' }],
    'table',
    periodLabel,
  );
  assert.equal(TABLE_GRID_COLUMNS, '140px minmax(48px, 180px) 44px 72px');
  for (const table of [layout, single, balanceOnly]) {
    assert.equal(table.gridTemplateColumns, TABLE_GRID_COLUMNS);
    assert.equal(table.hasResetColumn, true);
    assert.equal(table.disabledSpan, 3);
  }
  assert.deepEqual(
    single.rows.map((r) => r.group),
    [null],
  );

  const compactNoReset = describeUsageLayout(
    [{ kind: 'window', label: 'weekly', period: WEEKLY, usedPercent: 20 }],
    'compact',
    periodLabel,
  );
  assert.equal(compactNoReset.hasResetColumn, false);
  assert.equal(compactNoReset.disabledSpan, 2);
});

test('formatRelativeReset, formatUsageBalance, remainingShare, and usageSeverity boundaries', () => {
  const now = 1_700_000_000;
  const reset = (dt) => formatRelativeReset(now + dt, now * 1000);
  assert.deepEqual(
    [
      reset(0),
      reset(10),
      reset(59 * 60 + 40),
      reset(24 * 3_600 - 10),
      reset(24 * 3_600 + 40 * 60),
      reset(48 * 3_600 - 20 * 60),
      reset(WEEK_SECONDS),
      reset(WEEK_SECONDS + 1),
    ],
    ['soon', '1m', '1h', '1d', '1d 1h', '2d', '7d', null],
  );

  const intl = (v) => new Intl.NumberFormat('en-US', { maximumFractionDigits: 2 }).format(v);
  assert.deepEqual(
    [
      formatUsageBalance(-12.5, '$'),
      formatUsageBalance(-0.001, '$', intl),
      formatUsageBalance(-0.001, 'USD', intl),
      remainingShare(-5),
      usageSeverity(79.9),
      usageSeverity(80),
      usageSeverity(95),
    ],
    ['-$12.5', '$0', '0 USD', 100, 'normal', 'warning', 'danger'],
  );
});
