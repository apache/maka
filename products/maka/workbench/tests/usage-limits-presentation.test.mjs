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
  describeRelativeReset,
  describeUsageLayout,
  paceRemainingPercent,
  WEEK_SECONDS,
} from '../app/usageLimitsPresentation.ts';

const FIVE_HOURS = { kind: 'duration', seconds: 5 * 3_600 };
const WEEKLY = { kind: 'duration', seconds: WEEK_SECONDS };

test('describeUsageLayout deduplicates consecutive groups and derives columns', () => {
  const layout = describeUsageLayout([
    { kind: 'window', label: 'Gemini Models', period: FIVE_HOURS, usedPercent: 12, resetsAt: 1000 },
    { kind: 'window', label: 'Gemini Models', period: WEEKLY, usedPercent: 80, resetsAt: 2000 },
    { kind: 'balance', label: 'Purchased credits', amount: 0, unit: 'USD' },
    { kind: 'window', label: 'Gemini Models', period: FIVE_HOURS, usedPercent: 10 },
    { kind: 'window', label: 'Session', usedPercent: 25 },
    { kind: 'disabled', label: 'Burst', period: FIVE_HOURS },
  ]);

  assert.equal(layout.hasPeriodColumn, true);
  assert.equal(layout.hasResetColumn, true);
  assert.deepEqual(
    layout.rows.map((r) => [r.paired, r.groupHeading]),
    [
      [true, 'Gemini Models'],
      [true, null],
      [false, null],
      [true, 'Gemini Models'],
      [false, null],
      [true, 'Burst'],
    ],
  );

  const unpaired = describeUsageLayout([{ kind: 'window', label: 'Session', usedPercent: 10 }]);
  assert.deepEqual([unpaired.hasPeriodColumn, unpaired.hasResetColumn], [false, false]);
});

test('describeRelativeReset handles rollover boundaries and >7d dates', () => {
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
  assert.deepEqual(describeRelativeReset(now + WEEK_SECONDS + 1, nowMs), {
    kind: 'date',
    timestampMs: (now + WEEK_SECONDS + 1) * 1000,
  });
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
