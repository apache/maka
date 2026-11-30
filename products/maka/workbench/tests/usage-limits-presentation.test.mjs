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
  compactGroupHeading,
  describeRelativeReset,
  describeUsageLayout,
  formatUsageBalance,
  needsCountdownTick,
  paceRemainingPercent,
  remainingShare,
  USAGE_BAR_MAX_WIDTH,
  usageSeverity,
  WEEK_SECONDS,
} from '../app/usageLimitsPresentation.ts';

const FIVE_HOURS = { kind: 'duration', seconds: 5 * 3_600 };
const WEEKLY = { kind: 'duration', seconds: WEEK_SECONDS };

function assertRowColumnsConserved(layout) {
  const total = layout.columns.length;
  for (const row of layout.rows) {
    if (row.kind === 'summary') continue;
    const leadCols = row.inlineGroup ? 2 : row.labelSpan;
    if (row.kind === 'window') {
      const barCols = layout.mode === 'terminal' ? 0 : 1;
      const resetCols = layout.hasResetColumn ? 1 : 0;
      assert.equal(leadCols + barCols + 1 + resetCols, total, `window row ${row.key}`);
    } else {
      assert.equal(leadCols + row.disabledSpan, total, `disabled row ${row.key}`);
    }
  }
}

test('describeUsageLayout deduplicates groups and conserves column count across all modes', () => {
  const mixed = [
    { kind: 'window', label: 'Gemini Models', period: FIVE_HOURS, usedPercent: 12, resetsAt: 1000 },
    { kind: 'window', label: 'Gemini Models', period: WEEKLY, usedPercent: 80, resetsAt: 2000 },
    { kind: 'balance', label: 'Purchased credits', amount: 0, unit: 'USD' },
    { kind: 'window', label: 'Gemini Models', period: FIVE_HOURS, usedPercent: 10 },
    { kind: 'window', label: 'Session', usedPercent: 25 },
    { kind: 'disabled', label: 'Burst', period: FIVE_HOURS },
  ];

  const table = describeUsageLayout(mixed, 'table');
  assert.equal(table.hasPeriodColumn, true);
  assert.equal(table.hasResetColumn, true);
  assert.equal(table.columns.includes(`minmax(48px, ${USAGE_BAR_MAX_WIDTH}px)`), true);
  assert.deepEqual(
    table.rows.map((r) =>
      r.kind === 'summary' ? ['summary'] : [r.kind, r.paired, r.groupHeading, r.singletonGroup],
    ),
    [
      ['window', true, 'Gemini Models', false],
      ['window', true, null, false],
      ['summary'],
      ['window', true, 'Gemini Models', true],
      ['window', false, null, false],
      ['disabled', true, 'Burst', true],
    ],
  );

  const scenarios = [
    mixed,
    [{ kind: 'window', label: 'Session', usedPercent: 10 }],
    [{ kind: 'disabled', label: 'Burst', period: FIVE_HOURS }],
    [
      { kind: 'balance', label: 'Credits', amount: 12, unit: 'USD' },
      { kind: 'disabled', label: 'Burst', period: FIVE_HOURS },
    ],
    [{ kind: 'unlimited', label: 'Credits' }],
  ];

  for (const limits of scenarios) {
    for (const mode of ['table', 'compact', 'terminal']) {
      assertRowColumnsConserved(describeUsageLayout(limits, mode));
    }
  }

  const unpaired = describeUsageLayout([{ kind: 'window', label: 'Session', usedPercent: 10 }]);
  assert.deepEqual([unpaired.hasPeriodColumn, unpaired.hasResetColumn], [false, false]);
});

test('compactGroupHeading suppresses only singleton headings that match their period', () => {
  assert.equal(compactGroupHeading('Weekly', true, 'Weekly'), null);
  assert.equal(compactGroupHeading('Weekly', true, 'weekly'), null);
  assert.equal(compactGroupHeading('Weekly', false, 'Weekly'), 'Weekly');
  assert.equal(compactGroupHeading('Gemini Models', true, '5 hr'), 'Gemini Models');
  assert.equal(compactGroupHeading(null, false, '5 hr'), null);
});

test('describeRelativeReset rounds consistently across <1d and >=1d and switches to date >7d', () => {
  const now = 1_700_000_000;
  const nowMs = now * 1000;

  assert.deepEqual(describeRelativeReset(now, nowMs), { kind: 'soon' });
  assert.deepEqual(describeRelativeReset(now + 10, nowMs), { kind: 'minutes', minutes: 1 });
  assert.deepEqual(describeRelativeReset(now + 59 * 60 + 40, nowMs), {
    kind: 'hours',
    hours: 1,
    minutes: 0,
  });
  assert.deepEqual(describeRelativeReset(now + 24 * 3_600 - 10, nowMs), {
    kind: 'days',
    days: 1,
    hours: 0,
  });
  assert.deepEqual(describeRelativeReset(now + 24 * 3_600 + 20 * 60, nowMs), {
    kind: 'days',
    days: 1,
    hours: 0,
  });
  assert.deepEqual(describeRelativeReset(now + 24 * 3_600 + 40 * 60, nowMs), {
    kind: 'days',
    days: 1,
    hours: 1,
  });
  assert.deepEqual(describeRelativeReset(now + 48 * 3_600 - 20 * 60, nowMs), {
    kind: 'days',
    days: 2,
    hours: 0,
  });
  assert.deepEqual(describeRelativeReset(now + WEEK_SECONDS, nowMs), {
    kind: 'days',
    days: 7,
    hours: 0,
  });
  assert.deepEqual(describeRelativeReset(now + WEEK_SECONDS + 1, nowMs), {
    kind: 'date',
    timestampMs: (now + WEEK_SECONDS + 1) * 1000,
  });
});

test('needsCountdownTick tracks only active windows within the 7-day horizon', () => {
  const now = 1_700_000_000;
  const nowMs = now * 1000;

  assert.equal(
    needsCountdownTick([{ kind: 'window', usedPercent: 10, resetsAt: now }], nowMs),
    false,
  );
  assert.equal(
    needsCountdownTick([{ kind: 'window', usedPercent: 10, resetsAt: now + 1 }], nowMs),
    true,
  );
  assert.equal(
    needsCountdownTick([{ kind: 'window', usedPercent: 10, resetsAt: now + WEEK_SECONDS }], nowMs),
    true,
  );
  assert.equal(
    needsCountdownTick(
      [{ kind: 'window', usedPercent: 10, resetsAt: now + WEEK_SECONDS + 1 }],
      nowMs,
    ),
    false,
  );
  assert.equal(
    needsCountdownTick(
      [
        { kind: 'window', usedPercent: 10 },
        { kind: 'balance', amount: 5, unit: 'USD' },
        { kind: 'disabled', label: 'Burst', period: FIVE_HOURS },
      ],
      nowMs,
    ),
    false,
  );
});

test('paceRemainingPercent enforces strict window bounds and UTC monthly math', () => {
  const now = 1_700_000_000;

  assert.equal(paceRemainingPercent(FIVE_HOURS, now + 2.5 * 3_600, now * 1000), 50);
  assert.equal(paceRemainingPercent(FIVE_HOURS, now, now * 1000), null);
  assert.equal(paceRemainingPercent(FIVE_HOURS, now + 5 * 3_600, now * 1000), null);
  assert.equal(paceRemainingPercent(FIVE_HOURS, now + 5 * 3_600 + 1, now * 1000), null);

  // Calendar monthly windows handle year rollover (Jan -> Dec) and month-end clamping (Mar 31 -> Feb 28).
  const janReset = Date.UTC(2027, 0, 15) / 1000;
  assert.equal(paceRemainingPercent({ kind: 'monthly' }, janReset, Date.UTC(2026, 11, 30, 12)), 50);

  const marReset = Date.UTC(2026, 2, 31) / 1000;
  const marMid = (marReset * 1000 + Date.UTC(2026, 1, 28)) / 2;
  assert.equal(paceRemainingPercent({ kind: 'monthly' }, marReset, marMid), 50);
});

test('formatUsageBalance, remainingShare, and usageSeverity enforce shared quota contracts', () => {
  const intl = (value) =>
    new Intl.NumberFormat('en-US', { maximumFractionDigits: 2 }).format(value);

  assert.equal(formatUsageBalance(12.5, '$'), '$12.5');
  assert.equal(formatUsageBalance(-12.5, '$'), '-$12.5');
  assert.equal(formatUsageBalance(-0.005, '$', intl), '-$0.01');
  assert.equal(formatUsageBalance(-1.5, 'USD', intl), '-1.5 USD');
  assert.equal(formatUsageBalance(10, ' credits '), '10 credits');

  assert.equal(remainingShare(-5), 100);
  assert.equal(remainingShare(120), 0);
  assert.equal(usageSeverity(79.9), 'normal');
  assert.equal(usageSeverity(80), 'warning');
  assert.equal(usageSeverity(95), 'danger');
});
