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

export type CsvDelimiter = ',' | ';' | '\t';

export type CsvTruncationReason = 'max_rows' | 'max_cols' | 'max_bytes' | 'max_field_chars';

export type CsvTruncationInfo = {
  readonly reason: CsvTruncationReason;
  readonly parsedRows: number;
  readonly totalLines?: number;
  readonly omittedCols?: number;
  readonly truncatedCells?: number;
};

export type CsvLineSource = {
  /** Number of natural source lines (matches `CapturedFile.length`). */
  readonly length: number;
  /** Read one natural source line (matches `CapturedFile.at(index)`). */
  at(index: number): { readonly text: string };
};

export type ParseCsvOptions = {
  readonly fileName?: string;
  readonly delimiter?: CsvDelimiter;
  readonly maxRows?: number;
  readonly maxCols?: number;
  readonly maxBytes?: number;
  readonly maxFieldChars?: number;
  readonly emptyColumnTitle?: (index: number) => string;
};

export type ParsedCsv = {
  readonly delimiter: CsvDelimiter;
  readonly headers: string[];
  readonly rows: string[][];
  readonly columnCount: number;
  readonly rowCount: number;
  readonly truncated: CsvTruncationInfo | null;
};

export const DEFAULT_CSV_MAX_ROWS = 50_000;
export const DEFAULT_CSV_MAX_COLS = 200;
export const DEFAULT_CSV_MAX_BYTES = 10 * 1024 * 1024;
export const DEFAULT_CSV_MAX_FIELD_CHARS = 16_384;

const CANDIDATE_DELIMITERS: readonly CsvDelimiter[] = [',', '\t', ';'];
const DETECT_MAX_LINES = 24;
const DETECT_MAX_RECORDS = 10;
const DETECT_MAX_BYTES = 32 * 1024;

type ParserState = 'field_start' | 'unquoted' | 'quoted' | 'after_quote';

function defaultEmptyColumnTitle(index: number): string {
  return `Column ${index + 1}`;
}

function isTsvFileName(fileName?: string): boolean {
  if (!fileName) return false;
  return /\.tsv$/i.test(fileName.trim());
}

function utf8CodeUnitBytes(code: number): number {
  if (code <= 0x7f) return 1;
  if (code <= 0x7ff) return 2;
  if (code >= 0xd800 && code <= 0xdfff) return 2;
  return 3;
}

function stripBom(line: string): string {
  return line.charCodeAt(0) === 0xfeff ? line.slice(1) : line;
}

function isInsideField(state: ParserState): boolean {
  return state === 'unquoted' || state === 'quoted';
}

function truncateFieldText(value: string, maxFieldChars: number): string {
  if (maxFieldChars <= 1) return '…';
  let cut = Math.min(value.length, maxFieldChars - 1);
  if (cut > 0) {
    const lastCode = value.charCodeAt(cut - 1);
    if (lastCode >= 0xd800 && lastCode <= 0xdbff) {
      cut -= 1;
    }
  }
  return `${value.slice(0, cut)}…`;
}

function readSampleChunks(source: CsvLineSource): string[] {
  const totalLines = Math.max(0, source.length);
  const sampleChunks: string[] = [];
  let sampleBytes = 0;
  const limit = Math.min(totalLines, DETECT_MAX_LINES);
  for (let i = 0; i < limit; i++) {
    const raw = source.at(i).text;
    const chunk = i === 0 ? stripBom(raw) : raw;
    sampleChunks.push(chunk);
    sampleBytes += chunk.length;
    if (sampleBytes >= DETECT_MAX_BYTES) break;
  }
  return sampleChunks;
}

function countSampleRecords(sampleChunks: readonly string[], delimiter: CsvDelimiter): number[] {
  const counts: number[] = [];
  let state: ParserState = 'field_start';
  let pendingCr = false;
  let fieldCount = 0;
  let recordHasContent = false;
  let bytes = 0;

  const finishRecord = () => {
    if (fieldCount === 0 && !recordHasContent) return;
    counts.push(fieldCount);
    fieldCount = 0;
    recordHasContent = false;
  };

  outer: for (let c = 0; c < sampleChunks.length; c++) {
    const chunk = sampleChunks[c];
    for (let i = 0; i < chunk.length; i++) {
      const code = chunk.charCodeAt(i);
      bytes += utf8CodeUnitBytes(code);
      if (bytes > DETECT_MAX_BYTES) break outer;
      const ch = chunk[i];

      if (pendingCr) {
        pendingCr = false;
        if (ch === '\n') continue;
      }

      if (state === 'field_start') {
        if (ch === '"') {
          state = 'quoted';
          recordHasContent = true;
        } else if (ch === delimiter) {
          fieldCount += 1;
          recordHasContent = true;
        } else if (ch === '\r' || ch === '\n') {
          if (ch === '\r') pendingCr = true;
          if (fieldCount > 0 || recordHasContent) {
            fieldCount += 1;
            finishRecord();
            if (counts.length >= DETECT_MAX_RECORDS) break outer;
          }
        } else {
          state = 'unquoted';
          recordHasContent = true;
        }
      } else if (state === 'unquoted') {
        if (ch === delimiter) {
          fieldCount += 1;
          state = 'field_start';
        } else if (ch === '\r' || ch === '\n') {
          if (ch === '\r') pendingCr = true;
          fieldCount += 1;
          finishRecord();
          state = 'field_start';
          if (counts.length >= DETECT_MAX_RECORDS) break outer;
        }
      } else if (state === 'quoted') {
        if (ch === '"') {
          state = 'after_quote';
        } else if (ch === '\r') {
          pendingCr = true;
        }
      } else {
        if (ch === '"') {
          state = 'quoted';
        } else if (ch === delimiter) {
          fieldCount += 1;
          state = 'field_start';
        } else if (ch === '\r' || ch === '\n') {
          if (ch === '\r') pendingCr = true;
          fieldCount += 1;
          finishRecord();
          state = 'field_start';
          if (counts.length >= DETECT_MAX_RECORDS) break outer;
        } else {
          state = 'unquoted';
        }
      }
    }
  }

  if (counts.length < DETECT_MAX_RECORDS) {
    if (state === 'unquoted' || state === 'quoted' || state === 'after_quote') {
      fieldCount += 1;
      finishRecord();
    } else if (state === 'field_start' && (fieldCount > 0 || recordHasContent)) {
      fieldCount += 1;
      finishRecord();
    }
  }

  return counts;
}

function detectDelimiterFromChunks(sampleChunks: readonly string[]): CsvDelimiter {
  if (sampleChunks.length === 0) return ',';

  let bestDelimiter: CsvDelimiter = ',';
  let bestRatio = -1;
  let bestFirstCount = 0;

  for (const candidate of CANDIDATE_DELIMITERS) {
    const counts = countSampleRecords(sampleChunks, candidate);
    if (counts.length === 0) continue;
    const first = counts[0];
    if (first < 2) continue;

    let matching = 0;
    for (const c of counts) {
      if (c === first) matching += 1;
    }
    const ratio = matching / counts.length;

    // For multi-line samples, require at least half of sampled records (and at least one
    // data row) to agree with the header column count so a single-column CSV whose header
    // happens to contain ';' or '\t' is not misclassified.
    if (counts.length >= 2 && (ratio < 0.5 || matching < 2)) continue;

    if (ratio > bestRatio || (ratio === bestRatio && first > bestFirstCount)) {
      bestRatio = ratio;
      bestFirstCount = first;
      bestDelimiter = candidate;
    }
  }

  return bestDelimiter;
}

/**
 * Detect the delimiter (`,`, `;`, or `\t`) from the leading lines of a line source.
 * `.tsv` files always use `\t`; single-column or ambiguous `.csv` files default to `,`.
 */
export function detectCsvDelimiter(source: CsvLineSource, fileName?: string): CsvDelimiter {
  if (isTsvFileName(fileName)) return '\t';
  if (Math.max(0, source.length) === 0) return ',';
  return detectDelimiterFromChunks(readSampleChunks(source));
}

/**
 * Wrap a plain string as a lazy `CsvLineSource` without splitting the entire string into an array.
 */
export function createStringLineSource(text: string): CsvLineSource {
  if (text.length === 0) {
    return {
      length: 1,
      at: () => ({ text: '' }),
    };
  }
  const starts: number[] = [0];
  for (let i = 0; i < text.length; i++) {
    if (text.charCodeAt(i) === 10 && i + 1 < text.length) {
      starts.push(i + 1);
    }
  }
  return {
    length: starts.length,
    at(index: number) {
      const start = starts[index];
      if (start === undefined) return { text: '' };
      const end = starts[index + 1] ?? text.length;
      return { text: text.slice(start, end) };
    },
  };
}

/**
 * Stream-parse an RFC-4180 CSV/TSV directly from a `CsvLineSource` (such as `CapturedFile`),
 * enforcing row, column, byte, and per-field character budgets so huge or malformed files
 * never freeze the UI.
 */
export function parseCsvLines(source: CsvLineSource, options?: ParseCsvOptions): ParsedCsv {
  const maxRows = Math.max(0, Math.floor(options?.maxRows ?? DEFAULT_CSV_MAX_ROWS));
  const maxCols = Math.max(1, Math.floor(options?.maxCols ?? DEFAULT_CSV_MAX_COLS));
  const maxBytes = Math.max(1, Math.floor(options?.maxBytes ?? DEFAULT_CSV_MAX_BYTES));
  const maxFieldChars = Math.max(
    1,
    Math.floor(options?.maxFieldChars ?? DEFAULT_CSV_MAX_FIELD_CHARS),
  );
  const emptyColumnTitle = options?.emptyColumnTitle ?? defaultEmptyColumnTitle;
  const totalLines = Math.max(0, source.length);

  let cachedChunks: string[] | null = null;
  let delimiter: CsvDelimiter;
  if (options?.delimiter !== undefined) {
    delimiter = options.delimiter;
  } else if (isTsvFileName(options?.fileName)) {
    delimiter = '\t';
  } else if (totalLines === 0) {
    delimiter = ',';
  } else {
    cachedChunks = readSampleChunks(source);
    delimiter = detectDelimiterFromChunks(cachedChunks);
  }

  if (totalLines === 0) {
    return {
      delimiter,
      headers: [],
      rows: [],
      columnCount: 0,
      rowCount: 0,
      truncated: null,
    };
  }

  const stateBox: { header: string[] | null } = { header: null };
  const rows: string[][] = [];
  let currentRecord: string[] = [];
  let currentRecordCols = 0;
  let maxObservedCols = 0;
  let field = '';
  let fieldTruncated = false;
  let truncatedCells = 0;
  let state: ParserState = 'field_start';
  let pendingCr = false;
  let recordHasContent = false;
  let bytesConsumed = 0;
  let rowTruncated = false;
  let bytesTruncated = false;

  const appendSlice = (chunk: string, start: number, end: number) => {
    if (end <= start || currentRecordCols >= maxCols) return;
    if (fieldTruncated) return;
    const remaining = maxFieldChars - field.length;
    if (remaining <= 0) {
      fieldTruncated = true;
      return;
    }
    const available = end - start;
    if (available <= remaining) {
      field += chunk.slice(start, end);
    } else {
      field += chunk.slice(start, start + remaining);
      fieldTruncated = true;
    }
  };

  const appendChar = (ch: string) => {
    if (currentRecordCols >= maxCols || fieldTruncated) return;
    if (field.length >= maxFieldChars) {
      fieldTruncated = true;
      return;
    }
    field += ch;
  };

  const pushCurrentField = () => {
    if (currentRecordCols < maxCols) {
      if (fieldTruncated) {
        truncatedCells += 1;
        currentRecord.push(truncateFieldText(field, maxFieldChars));
      } else {
        currentRecord.push(field);
      }
    }
    currentRecordCols += 1;
    field = '';
    fieldTruncated = false;
  };

  const pushEmptyField = () => {
    if (currentRecordCols < maxCols) {
      currentRecord.push('');
    }
    currentRecordCols += 1;
  };

  const commitRecord = (): boolean => {
    if (currentRecordCols === 0 && !recordHasContent) {
      return true;
    }
    if (currentRecordCols > maxObservedCols) {
      maxObservedCols = currentRecordCols;
    }
    if (stateBox.header === null) {
      stateBox.header = currentRecord;
    } else {
      if (rows.length >= maxRows) {
        rowTruncated = true;
        currentRecord = [];
        currentRecordCols = 0;
        recordHasContent = false;
        return false;
      }
      rows.push(currentRecord);
    }
    currentRecord = [];
    currentRecordCols = 0;
    recordHasContent = false;
    return true;
  };

  const canStartAnotherRecord = (): boolean => {
    if (stateBox.header !== null && rows.length >= maxRows) {
      rowTruncated = true;
      return false;
    }
    return true;
  };

  outer: for (let lineIndex = 0; lineIndex < totalLines; lineIndex++) {
    let chunk: string;
    if (cachedChunks !== null && lineIndex < cachedChunks.length) {
      chunk = cachedChunks[lineIndex];
      cachedChunks[lineIndex] = '';
    } else {
      const rawLine = source.at(lineIndex).text;
      chunk = lineIndex === 0 ? stripBom(rawLine) : rawLine;
    }

    let segStart = isInsideField(state) ? 0 : -1;

    for (let i = 0; i < chunk.length; i++) {
      const code = chunk.charCodeAt(i);
      const charBytes = utf8CodeUnitBytes(code);
      if (bytesConsumed + charBytes > maxBytes) {
        if (segStart >= 0) appendSlice(chunk, segStart, i);
        bytesTruncated = true;
        break outer;
      }
      bytesConsumed += charBytes;

      const ch = chunk[i];

      if (pendingCr) {
        pendingCr = false;
        if (ch === '\n') {
          if (state === 'quoted') segStart = i + 1;
          continue;
        }
      }

      if (state === 'field_start') {
        if (ch === '"') {
          if (currentRecordCols === 0 && !recordHasContent && !canStartAnotherRecord()) {
            break outer;
          }
          state = 'quoted';
          recordHasContent = true;
          segStart = i + 1;
        } else if (ch === delimiter) {
          if (currentRecordCols === 0 && !recordHasContent && !canStartAnotherRecord()) {
            break outer;
          }
          pushEmptyField();
          recordHasContent = true;
        } else if (ch === '\r' || ch === '\n') {
          if (ch === '\r') pendingCr = true;
          if (currentRecordCols > 0 || recordHasContent) {
            pushEmptyField();
            if (!commitRecord()) break outer;
          }
        } else {
          if (currentRecordCols === 0 && !recordHasContent && !canStartAnotherRecord()) {
            break outer;
          }
          state = 'unquoted';
          recordHasContent = true;
          segStart = i;
        }
      } else if (state === 'unquoted') {
        if (ch === delimiter) {
          if (segStart >= 0) appendSlice(chunk, segStart, i);
          segStart = -1;
          pushCurrentField();
          state = 'field_start';
        } else if (ch === '\r' || ch === '\n') {
          if (segStart >= 0) appendSlice(chunk, segStart, i);
          segStart = -1;
          if (ch === '\r') pendingCr = true;
          pushCurrentField();
          state = 'field_start';
          if (!commitRecord()) break outer;
        }
      } else if (state === 'quoted') {
        if (ch === '"') {
          if (segStart >= 0) appendSlice(chunk, segStart, i);
          segStart = -1;
          state = 'after_quote';
        } else if (ch === '\r') {
          if (segStart >= 0) appendSlice(chunk, segStart, i);
          pendingCr = true;
          appendChar('\n');
          segStart = i + 1;
        }
      } else {
        // state === 'after_quote'
        if (ch === '"') {
          appendChar('"');
          state = 'quoted';
          segStart = i + 1;
        } else if (ch === delimiter) {
          pushCurrentField();
          state = 'field_start';
        } else if (ch === '\r' || ch === '\n') {
          if (ch === '\r') pendingCr = true;
          pushCurrentField();
          state = 'field_start';
          if (!commitRecord()) break outer;
        } else {
          // Malformed trailing character after closing quote: recover without throwing.
          state = 'unquoted';
          segStart = i;
        }
      }
    }

    if (segStart >= 0 && (state === 'unquoted' || state === 'quoted')) {
      appendSlice(chunk, segStart, chunk.length);
    }
  }

  // Finalize any in-progress record at EOF.
  // If truncated by byte budget after the header was already parsed, drop the partial tail record
  // so the table never displays a half-cut row. If truncated inside the header itself, keep what
  // was parsed so far so the user still sees the column names.
  if (!rowTruncated && (!bytesTruncated || stateBox.header === null)) {
    if (state === 'unquoted' || state === 'quoted' || state === 'after_quote') {
      pushCurrentField();
      commitRecord();
    } else if (state === 'field_start' && (currentRecordCols > 0 || recordHasContent)) {
      pushEmptyField();
      commitRecord();
    }
  }

  const headerRow = stateBox.header;
  if (headerRow === null || maxObservedCols === 0) {
    return {
      delimiter,
      headers: [],
      rows: [],
      columnCount: 0,
      rowCount: 0,
      truncated: bytesTruncated ? { reason: 'max_bytes', parsedRows: 0, totalLines } : null,
    };
  }

  const columnCount = Math.min(maxCols, maxObservedCols);
  const omittedCols = Math.max(0, maxObservedCols - maxCols);

  const headers: string[] = new Array(columnCount);
  for (let i = 0; i < columnCount; i++) {
    const raw = headerRow[i] ?? '';
    headers[i] = raw.trim().length > 0 ? raw : emptyColumnTitle(i);
  }

  for (let r = 0; r < rows.length; r++) {
    const row = rows[r];
    if (row.length < columnCount) {
      for (let c = row.length; c < columnCount; c++) {
        row.push('');
      }
    }
  }

  let truncated: CsvTruncationInfo | null = null;
  if (bytesTruncated) {
    truncated = {
      reason: 'max_bytes',
      parsedRows: rows.length,
      totalLines,
      ...(omittedCols > 0 ? { omittedCols } : {}),
      ...(truncatedCells > 0 ? { truncatedCells } : {}),
    };
  } else if (rowTruncated) {
    truncated = {
      reason: 'max_rows',
      parsedRows: rows.length,
      totalLines,
      ...(omittedCols > 0 ? { omittedCols } : {}),
      ...(truncatedCells > 0 ? { truncatedCells } : {}),
    };
  } else if (omittedCols > 0) {
    truncated = {
      reason: 'max_cols',
      parsedRows: rows.length,
      totalLines,
      omittedCols,
      ...(truncatedCells > 0 ? { truncatedCells } : {}),
    };
  } else if (truncatedCells > 0) {
    truncated = {
      reason: 'max_field_chars',
      parsedRows: rows.length,
      totalLines,
      truncatedCells,
    };
  }

  return {
    delimiter,
    headers,
    rows,
    columnCount,
    rowCount: rows.length,
    truncated,
  };
}

/**
 * Convenience helper for parsing an in-memory CSV/TSV string.
 */
export function parseCsvText(text: string, options?: ParseCsvOptions): ParsedCsv {
  return parseCsvLines(createStringLineSource(text), options);
}
