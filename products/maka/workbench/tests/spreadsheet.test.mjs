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
  computeShortPageFollowUpOffset,
  computeSpreadsheetFetchOffset,
  formatSpreadsheetBytes,
  isSpreadsheetFileName,
  isSpreadsheetNumericColumn,
  needsSpreadsheetPageFetch,
  observeEffectiveSpreadsheetPageSize,
} from '../app/viewers/spreadsheet.ts';

test('recognizes supported spreadsheet extensions case-insensitively', () => {
  for (const name of [
    'report.xlsx',
    'REPORT.XLSX',
    'budget.xls',
    'macro.xlsm',
    'fast.xlsb',
    'calc.ods',
    '  folder/2026 Q4.ODS  ',
  ]) {
    assert.equal(isSpreadsheetFileName(name), true, name);
  }
  for (const name of ['', '   ', 'data.csv', 'data.tsv', 'notes.md', 'xlsx', 'report.xlsx.bak']) {
    assert.equal(isSpreadsheetFileName(name), false, name);
  }
});

test('computes centered pagination fetch offsets within sheet bounds', () => {
  assert.equal(computeSpreadsheetFetchOffset(0, 0, 20, 400), 0);
  assert.equal(computeSpreadsheetFetchOffset(120, 0, 20, 400), 0);
  assert.equal(computeSpreadsheetFetchOffset(20_000, 0, 30, 400), 0);
  assert.equal(computeSpreadsheetFetchOffset(20_000, 1_000, 1_040, 400), 820);
  assert.equal(computeSpreadsheetFetchOffset(20_000, 19_980, 20_000, 400), 19_600);
});

test('detects when visible viewport requires fetching another spreadsheet page', () => {
  assert.equal(needsSpreadsheetPageFetch(0, 100, 100, 0, 30, 80), false);
  assert.equal(needsSpreadsheetPageFetch(0, 400, 20_000, 0, 40, 80), false);
  assert.equal(needsSpreadsheetPageFetch(0, 400, 20_000, 300, 330, 80), true);
  assert.equal(needsSpreadsheetPageFetch(400, 800, 20_000, 430, 460, 80), true);
  assert.equal(needsSpreadsheetPageFetch(400, 800, 20_000, 500, 540, 80), false);
  assert.equal(needsSpreadsheetPageFetch(400, 800, 20_000, 1_200, 1_230, 80), true);
});

test('detects numeric columns while skipping text header row 0', () => {
  const rows = [
    ['Region', 'Revenue', 'Margin', 'Notes'],
    ['APAC', '1,250.50', '18.5%', 'ok'],
    ['EMEA', '980', '-4.2%', ''],
  ];
  assert.equal(isSpreadsheetNumericColumn(rows, 0), false);
  assert.equal(isSpreadsheetNumericColumn(rows, 1), true);
  assert.equal(isSpreadsheetNumericColumn(rows, 2), true);
  assert.equal(isSpreadsheetNumericColumn(rows, 3), false);
  assert.equal(isSpreadsheetNumericColumn([['42']], 0), true);
  assert.equal(isSpreadsheetNumericColumn([['Header']], 0), false);
});

test('adapts pagination window and margin when backend truncates pages by 512 KiB budget', () => {
  // 2,000-row sheet where each 512 KiB page holds only 98 rows.
  const effective = observeEffectiveSpreadsheetPageSize(400, 0, 98, 2_000, 400);
  assert.equal(effective, 98);
  // EOF tail page must not shrink effective page size below observed density.
  assert.equal(observeEffectiveSpreadsheetPageSize(98, 1_960, 40, 2_000, 400), 98);

  // Scrolling to middle [500, 530] centers within the 98-row window so [466, 564) covers [500, 530].
  const midOffset = computeSpreadsheetFetchOffset(2_000, 500, 530, effective);
  assert.equal(midOffset, 466);
  assert.equal(midOffset <= 500 && midOffset + effective >= 530, true);

  // Scrolling to bottom [1970, 2000] fetches [1902, 2000), reaching the final rows.
  const bottomOffset = computeSpreadsheetFetchOffset(2_000, 1_970, 2_000, effective);
  assert.equal(bottomOffset, 1_902);
  assert.equal(bottomOffset + effective >= 2_000, true);

  // Short-page margin clamping prevents ping-pong back to page 0 when loaded=[100, 198) and visible=[125, 155].
  assert.equal(needsSpreadsheetPageFetch(100, 198, 2_000, 125, 155, 80), false);
  // Even when prefetch triggers near the top edge [103, 133], the centered offset is 69 (not 0),
  // so [69, 167) keeps covering [103, 133] instead of snapping back to [0, 98).
  assert.equal(needsSpreadsheetPageFetch(100, 198, 2_000, 103, 133, 80), true);
  assert.equal(computeSpreadsheetFetchOffset(2_000, 103, 133, effective), 69);

  // Non-uniform density jump: page 0 was 400 rows, user jumped to [1970, 2000], backend returned
  // byte-capped [1600, 1698). Follow-up must immediately advance to 1902 so the bottom is covered.
  assert.equal(computeShortPageFollowUpOffset(2_000, 1_600, 1_698, 1_970, 2_000, 98, false), 1_902);
  // Final retry snaps directly to visibleStart to guarantee coverage even on steeper density cliffs.
  assert.equal(computeShortPageFollowUpOffset(2_000, 1_902, 1_950, 1_970, 2_000, 48, true), 1_970);
  // Already-covered viewport returns null.
  assert.equal(computeShortPageFollowUpOffset(2_000, 1_902, 2_000, 1_970, 2_000, 98, false), null);
});

test('formats spreadsheet byte counts cleanly', () => {
  assert.equal(formatSpreadsheetBytes(512), '512 B');
  assert.equal(formatSpreadsheetBytes(1024), '1 KB');
  assert.equal(formatSpreadsheetBytes(1536), '1.5 KB');
  assert.equal(formatSpreadsheetBytes(32 * 1024 * 1024), '32 MB');
  assert.equal(formatSpreadsheetBytes(48.25 * 1024 * 1024), '48.3 MB');
});
