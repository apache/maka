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

export const SPREADSHEET_PAGE_ROWS = 400;
export const SPREADSHEET_REFILL_MARGIN = 80;

const SPREADSHEET_EXT_RE = /\.(?:xlsx|xlsm|xls|xlsb|ods)$/i;
const NUMERIC_SAMPLE_ROWS = 48;
const NUMERIC_CELL_RE = /^[+-]?(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?%?$/;

export function isSpreadsheetFileName(fileName: string): boolean {
  const trimmed = fileName.trim();
  if (!trimmed) return false;
  return SPREADSHEET_EXT_RE.test(trimmed);
}

export function computeSpreadsheetFetchOffset(
  totalRows: number,
  visibleStart: number,
  visibleEnd: number,
  pageSize: number = SPREADSHEET_PAGE_ROWS,
): number {
  if (totalRows <= 0 || pageSize <= 0 || totalRows <= pageSize) return 0;
  const clampedStart = Math.max(0, Math.min(totalRows - 1, visibleStart));
  const clampedEnd = Math.max(clampedStart, Math.min(totalRows, visibleEnd));
  const span = clampedEnd - clampedStart;
  const centered = Math.floor(clampedStart - Math.max(0, pageSize - span) / 2);
  return Math.max(0, Math.min(totalRows - pageSize, centered));
}

export function needsSpreadsheetPageFetch(
  loadedStart: number,
  loadedEnd: number,
  totalRows: number,
  visibleStart: number,
  visibleEnd: number,
  margin: number = SPREADSHEET_REFILL_MARGIN,
): boolean {
  if (totalRows <= 0) return false;
  if (loadedStart <= 0 && loadedEnd >= totalRows) return false;
  if (visibleStart < loadedStart || visibleEnd > loadedEnd) return true;
  if (loadedStart > 0 && visibleStart < loadedStart + margin) return true;
  if (loadedEnd < totalRows && visibleEnd > loadedEnd - margin) return true;
  return false;
}

/**
 * Detect whether a spreadsheet column holds numeric values.
 * Because spreadsheets keep row 0 inside `rows` (with A/B/C column headers), skip row 0 when
 * there are multiple rows and row 0 looks like a text label.
 */
export function isSpreadsheetNumericColumn(
  rows: readonly (readonly string[])[],
  colIndex: number,
): boolean {
  const limit = Math.min(rows.length, NUMERIC_SAMPLE_ROWS);
  if (limit === 0) return false;
  let startRow = 0;
  if (limit > 1) {
    const first = rows[0]?.[colIndex]?.trim() ?? '';
    if (first && !NUMERIC_CELL_RE.test(first)) {
      startRow = 1;
    }
  }
  let seen = 0;
  for (let r = startRow; r < limit; r++) {
    const raw = rows[r]?.[colIndex]?.trim() ?? '';
    if (!raw) continue;
    if (!NUMERIC_CELL_RE.test(raw)) return false;
    seen += 1;
  }
  return seen > 0;
}

export function formatSpreadsheetBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1).replace(/\.0$/, '')} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1).replace(/\.0$/, '')} MB`;
}
