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
  computeSpreadsheetFetchOffset,
  formatSpreadsheetBytes,
  isSpreadsheetFileName,
  isSpreadsheetNumericColumn,
  needsSpreadsheetPageFetch,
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

test('formats spreadsheet byte counts cleanly', () => {
  assert.equal(formatSpreadsheetBytes(512), '512 B');
  assert.equal(formatSpreadsheetBytes(1024), '1 KB');
  assert.equal(formatSpreadsheetBytes(1536), '1.5 KB');
  assert.equal(formatSpreadsheetBytes(32 * 1024 * 1024), '32 MB');
  assert.equal(formatSpreadsheetBytes(48.25 * 1024 * 1024), '48.3 MB');
});
