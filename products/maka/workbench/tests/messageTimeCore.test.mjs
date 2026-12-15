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
  calendarDayKey,
  formatDayDividerLabel,
  formatMessageDateTime,
  formatMessageTime,
  isValidMessageTimestamp,
  nextDayTickDelay,
} from '../app/messageTimeCore.ts';

const utc = (y, m, d, h = 0, min = 0, s = 0, ms = 0) => Date.UTC(y, m - 1, d, h, min, s, ms);

test('messageTimeCore formats same-day, cross-day, cross-year, divider, and full timestamps without relative text', () => {
  const msg = utc(2026, 12, 10, 23, 20);
  const en24 = { locale: 'en-US', timeZone: 'UTC', hourCycle: 'h23' };
  const en12 = { locale: 'en-US', timeZone: 'UTC', hourCycle: 'h12' };
  const zh24 = { locale: 'zh-CN', timeZone: 'UTC', hourCycle: 'h23' };

  assert.equal(formatMessageTime(msg, utc(2026, 12, 10, 23, 50), en24), '23:20');
  assert.equal(formatMessageTime(msg, utc(2026, 12, 10, 23, 50), en12), '11:20 PM');

  const enCrossDay = formatMessageTime(msg, utc(2026, 12, 11, 9, 0), en12);
  assert.match(enCrossDay, /Dec 10.*11:20 PM/);
  assert.doesNotMatch(enCrossDay, /2026|Yesterday/i);

  const zhCrossDay = formatMessageTime(msg, utc(2026, 12, 11, 9, 0), zh24);
  assert.match(zhCrossDay, /12月10日.*23:20/);
  assert.doesNotMatch(zhCrossDay, /2026|昨天/);

  assert.match(formatMessageTime(msg, utc(2027, 1, 1, 0, 5), en24), /Dec 10, 2026.*23:20/);
  assert.match(formatMessageTime(msg, utc(2027, 1, 1, 0, 5), zh24), /2026年12月10日.*23:20/);
  assert.match(formatMessageDateTime(msg, en12), /Dec 10, 2026.*11:20 PM/);

  const sameDayDiv = formatDayDividerLabel(msg, utc(2026, 12, 10, 23, 50), en24);
  assert.equal(sameDayDiv.short, '23:20');
  assert.match(sameDayDiv.long, /Dec 10.*Thursday.*23:20/);
  assert.doesNotMatch(sameDayDiv.long, /2026/);

  const crossYearDiv = formatDayDividerLabel(msg, utc(2027, 1, 1, 0, 5), en24);
  assert.equal(crossYearDiv.short, null);
  assert.match(crossYearDiv.long, /Dec 10, 2026.*Thursday.*23:20/);

  assert.equal(isValidMessageTimestamp(msg), true);
  assert.equal(isValidMessageTimestamp(0), true);
  assert.equal(isValidMessageTimestamp(Number.NaN), false);
  assert.equal(isValidMessageTimestamp(Number.POSITIVE_INFINITY), false);
  assert.equal(isValidMessageTimestamp(1e16), false);
  assert.equal(isValidMessageTimestamp(undefined), false);
  assert.equal(isValidMessageTimestamp(null), false);
  assert.equal(calendarDayKey(Number.NaN, 'UTC'), '');
  assert.equal(calendarDayKey(1e16, 'UTC'), '');
  assert.equal(formatMessageTime(Number.NaN, msg, en24), '');
  assert.deepEqual(formatDayDividerLabel(Number.NaN, msg, en24), { short: null, long: '' });
});

test('nextDayTickDelay locates the exact first civil-day boundary across regular, half-hour, DST, and 27h days', () => {
  const cases = [
    ['UTC', utc(2026, 12, 10, 23, 59, 59, 999), utc(2026, 12, 11, 0, 0)],
    ['Asia/Kolkata', utc(2026, 12, 10, 18, 29, 30), utc(2026, 12, 10, 18, 30)],
    ['America/New_York', utc(2026, 3, 8, 5, 1), utc(2026, 3, 9, 4, 0)],
    ['America/New_York', utc(2026, 11, 1, 4, 1), utc(2026, 11, 2, 5, 0)],
    ['America/Goose_Bay', utc(2009, 11, 1, 2, 55), utc(2009, 11, 1, 3, 0)],
    ['Antarctica/Casey', utc(2023, 3, 8, 13, 1), utc(2023, 3, 9, 16, 0)],
  ];
  for (const [tz, now, expectedAt] of cases) {
    const startKey = calendarDayKey(now, tz);
    const delay = nextDayTickDelay(now, tz);
    assert.equal(delay, expectedAt - now, tz);
    assert.equal(calendarDayKey(now + delay - 1, tz), startKey, tz);
    assert.notEqual(calendarDayKey(now + delay, tz), startKey, tz);
  }
});
