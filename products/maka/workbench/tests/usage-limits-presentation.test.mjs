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
  DAY_SECONDS,
  describeRelativeReset,
  describeUsageLayout,
  formatUsageBalance,
  needsUsageClockTick,
  paceRemainingPercent,
  remainingShare,
  usageSeverity,
  WEEK_SECONDS,
} from '../app/usageLimitsPresentation.ts';

const FIVE_HOURS = { kind: 'duration', seconds: 5 * 3_600 };
const WEEKLY = { kind: 'duration', seconds: WEEK_SECONDS };
const THIRTY_DAYS = { kind: 'duration', seconds: 30 * DAY_SECONDS };

test('describeUsageLayout deduplicates consecutive groups and compactGroupHeading preserves multi-row groups', () => {
  const layout = describeUsageLayout([
    { kind: 'window', label: 'Gemini Models', period: FIVE_HOURS, usedPercent: 12, resetsAt: 1000 },
    { kind: 'window', label: 'Gemini Models', period: WEEKLY, usedPercent: 80, resetsAt: 2000 },
    { kind: 'balance', label: 'Purchased credits', amount: 0, unit: 'USD' },
    { kind: 'window', label: 'Gemini Models', period: FIVE_HOURS, usedPercent: 10 },
    { kind: 'window', label: 'Session', usedPercent: 25 },
    { kind: 'disabled', label: 'Burst', period: FIVE_HOURS },
  ]);

  assert.deepEqual([layout.hasPeriodColumn, layout.hasResetColumn], [true, true]);
  assert.deepEqual(
    layout.rows.map((r) =>
      r.kind === 'summary'
        ? ['summary']
        : [r.limit.kind, r.paired, r.groupHeading, r.singletonGroup],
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

  const unpaired = describeUsageLayout([{ kind: 'window', label: 'Session', usedPercent: 10 }]);
  assert.deepEqual([unpaired.hasPeriodColumn, unpaired.hasResetColumn], [false, false]);
  assert.equal(compactGroupHeading('Weekly', true, 'weekly'), null);
  assert.equal(compactGroupHeading('Weekly', false, 'Weekly'), 'Weekly');
  assert.equal(compactGroupHeading('Gemini Models', true, '5 hr'), 'Gemini Models');
});

test('describeRelativeReset and needsUsageClockTick handle countdown and long-period pace boundaries', () => {
  const now = 1_700_000_000;
  const nowMs = now * 1000;
  const reset = (offset) => describeRelativeReset(now + offset, nowMs);
  const days = (d, h) => ({ kind: 'days', days: d, hours: h });

  assert.deepEqual(reset(0), { kind: 'soon' });
  assert.deepEqual(reset(10), { kind: 'minutes', minutes: 1 });
  assert.deepEqual(reset(59 * 60 + 40), { kind: 'hours', hours: 1, minutes: 0 });
  assert.deepEqual(reset(24 * 3_600 - 10), days(1, 0));
  assert.deepEqual(reset(24 * 3_600 + 20 * 60), days(1, 0));
  assert.deepEqual(reset(24 * 3_600 + 40 * 60), days(1, 1));
  assert.deepEqual(reset(48 * 3_600 - 20 * 60), days(2, 0));
  assert.deepEqual(reset(WEEK_SECONDS), days(7, 0));
  assert.deepEqual(reset(WEEK_SECONDS + 1), {
    kind: 'date',
    timestampMs: (now + WEEK_SECONDS + 1) * 1000,
  });

  // 30-day window resetting in 10 days has an active pace marker on desktop, but does not tick on terminal.
  const longWindow = [
    { kind: 'window', period: THIRTY_DAYS, usedPercent: 30, resetsAt: now + 10 * DAY_SECONDS },
  ];
  assert.equal(needsUsageClockTick(longWindow, nowMs, { includePace: true }), true);
  assert.equal(needsUsageClockTick(longWindow, nowMs, { includePace: false }), false);

  // Out-of-window >7d reset (5h window resetting in 10d) has neither countdown nor pace.
  const outOfWindow = [
    { kind: 'window', period: FIVE_HOURS, usedPercent: 0, resetsAt: now + 10 * DAY_SECONDS },
  ];
  assert.equal(needsUsageClockTick(outOfWindow, nowMs, { includePace: true }), false);

  const tick = (resetsAt) =>
    needsUsageClockTick(
      [{ kind: 'window', period: FIVE_HOURS, usedPercent: 10, resetsAt }],
      nowMs,
      {
        includePace: true,
      },
    );
  assert.deepEqual([tick(now), tick(now + 1), tick(now + WEEK_SECONDS)], [false, true, true]);
});

test('paceRemainingPercent enforces strict window bounds and UTC monthly math', () => {
  const now = 1_700_000_000;
  assert.equal(paceRemainingPercent(FIVE_HOURS, now + 2.5 * 3_600, now * 1000), 50);
  assert.equal(paceRemainingPercent(FIVE_HOURS, now, now * 1000), null);
  assert.equal(paceRemainingPercent(FIVE_HOURS, now + 5 * 3_600, now * 1000), null);
  assert.equal(paceRemainingPercent(FIVE_HOURS, now + 5 * 3_600 + 1, now * 1000), null);

  const janReset = Date.UTC(2027, 0, 15) / 1000;
  assert.equal(paceRemainingPercent({ kind: 'monthly' }, janReset, Date.UTC(2026, 11, 30, 12)), 50);
  const marReset = Date.UTC(2026, 2, 31) / 1000;
  const marMid = (marReset * 1000 + Date.UTC(2026, 1, 28)) / 2;
  assert.equal(paceRemainingPercent({ kind: 'monthly' }, marReset, marMid), 50);
});

test('formatUsageBalance, remainingShare, and usageSeverity enforce shared quota contracts', () => {
  const intl = (v) => new Intl.NumberFormat('en-US', { maximumFractionDigits: 2 }).format(v);
  assert.equal(formatUsageBalance(12.5, '$'), '$12.5');
  assert.equal(formatUsageBalance(-12.5, '$'), '-$12.5');
  assert.equal(formatUsageBalance(-0.005, '$', intl), '-$0.01');
  assert.equal(formatUsageBalance(-1.5, 'USD', intl), '-1.5 USD');
  assert.equal(formatUsageBalance(10, ' credits '), '10 credits');
  assert.deepEqual([remainingShare(-5), remainingShare(120)], [100, 0]);
  assert.deepEqual(
    [usageSeverity(79.9), usageSeverity(80), usageSeverity(95)],
    ['normal', 'warning', 'danger'],
  );
});
