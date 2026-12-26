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
  readonly length: number;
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
  readonly headerRow: string[];
  readonly headers: string[];
  readonly rows: string[][];
  readonly columnCount: number;
  readonly rowCount: number;
  readonly truncated: CsvTruncationInfo | null;
  readonly truncatedColumnsByRow?: ReadonlyMap<number, ReadonlySet<number>>;
};

export function csvGridRowCount(data: ParsedCsv): number {
  return data.headerRow.length ? data.rowCount + 1 : 0;
}

export function csvGridRow(data: ParsedCsv, index: number): string[] | undefined {
  return index === 0 && data.headerRow.length ? data.headerRow : data.rows[index - 1];
}

// Calibrated against QuickJS (no JIT): keeps even manual opt-in Table parsing sub-second while
// CurrentFile defaults files > 2 MiB to the virtualized source editor.
export const DEFAULT_CSV_MAX_ROWS = 20_000;
export const DEFAULT_CSV_MAX_COLS = 200;
export const DEFAULT_CSV_MAX_BYTES = 4 * 1024 * 1024;
export const DEFAULT_CSV_MAX_FIELD_CHARS = 16_384;

const CANDIDATE_DELIMITERS: readonly CsvDelimiter[] = [',', '\t', ';'];
const DETECT_MAX_LINES = 24;
const DETECT_MAX_RECORDS = 10;
const DETECT_MAX_BYTES = 32 * 1024;
const DETECT_MAX_TAIL_BYTES = 256 * 1024;
const DETECT_MAX_QUOTED_SCAN = DEFAULT_CSV_MAX_BYTES;

const CODE_TAB = 9;
const CODE_LF = 10;
const CODE_CR = 13;
const CODE_QUOTE = 34;

type ParserState = 'field_start' | 'unquoted' | 'quoted' | 'after_quote';

function defaultEmptyColumnTitle(index: number): string {
  return `Column ${index + 1}`;
}

export function isCsvFileName(fileName: string): boolean {
  return /\.(?:csv|tsv)$/i.test(fileName.trim());
}

function isTsvFileName(fileName?: string): boolean {
  if (!fileName) return false;
  return /\.tsv$/i.test(fileName.trim());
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
  // Avoid splitting a UTF-16 surrogate pair at the truncation boundary.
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

function countSampleRecords(
  source: CsvLineSource,
  sampleChunks: readonly string[],
  delimiter: CsvDelimiter,
): number[] {
  const delimiterCode = delimiter.charCodeAt(0);
  const totalLines = Math.max(0, source.length);
  const counts: number[] = [];
  let state: ParserState = 'field_start';
  let pendingCr = false;
  let fieldCount = 0;
  let recordHasContent = false;
  let bytes = 0;
  let cutMidRecord = false;

  const finishRecord = () => {
    if (fieldCount === 0 && !recordHasContent) return;
    counts.push(fieldCount);
    fieldCount = 0;
    recordHasContent = false;
  };

  // The sampled lines are shared with the parser, so lines past the window are read on demand. A
  // record cut by the line or byte budget continues past the window, and a quoted field cannot be
  // scored until its closing quote is seen: drop it and a long quoted header leaves the real
  // delimiter without evidence, keep the observed fields and a truncated first data row confirms a
  // multi-column header. Resolve the record past the budget instead, bounded by the tail allowance.
  // The window stays closed between records so later rows never vote and no line is fetched twice.
  let chunkIndex = 0;
  let lineIndex = sampleChunks.length;
  let text = '';
  let i = 0;
  let pastWindow = false;
  let resolvingQuoted = false;
  let quotedScanChars = 0;

  const recordInProgress = () => state !== 'field_start' || fieldCount > 0 || recordHasContent;

  while (true) {
    if (bytes >= DETECT_MAX_BYTES && !recordInProgress()) break;

    if (i >= text.length) {
      if (chunkIndex < sampleChunks.length) {
        text = sampleChunks[chunkIndex];
        chunkIndex += 1;
      } else if (lineIndex < totalLines && recordInProgress()) {
        pastWindow = true;
        text = source.at(lineIndex).text;
        lineIndex += 1;
      } else {
        break;
      }
      i = 0;
      if (text.length === 0) continue;
    }

    // A quoted field cut by the tail allowance still has an unknown field count until its closing
    // quote. Skip its content with indexOf instead of scanning it character by character, and cap
    // the skipped text so an unclosed quote stays bounded.
    if (resolvingQuoted && state === 'quoted') {
      const close = text.indexOf('"', i);
      const stop = close === -1 ? text.length : close;
      quotedScanChars += stop - i;
      if (quotedScanChars > DETECT_MAX_QUOTED_SCAN) {
        cutMidRecord = true;
        break;
      }
      i = stop;
      if (close === -1) continue;
    }

    const code = text.charCodeAt(i);
    i += 1;
    bytes += code <= 0x7f ? 1 : code <= 0x7ff ? 2 : code >= 0xd800 && code <= 0xdfff ? 2 : 3;
    const pastBudget = bytes > DETECT_MAX_BYTES;
    if (pastBudget && bytes > DETECT_MAX_BYTES + DETECT_MAX_TAIL_BYTES) {
      if (!resolvingQuoted && state === 'quoted') {
        resolvingQuoted = true;
      } else if (!resolvingQuoted) {
        cutMidRecord = true;
        break;
      } else {
        quotedScanChars += 1;
        if (quotedScanChars > DETECT_MAX_QUOTED_SCAN) {
          cutMidRecord = true;
          break;
        }
      }
    }

    if (pendingCr) {
      pendingCr = false;
      if (code === CODE_LF) continue;
    }

    let recordDone = false;

    if (state === 'field_start') {
      if (code === CODE_QUOTE) {
        state = 'quoted';
        recordHasContent = true;
      } else if (code === delimiterCode) {
        fieldCount += 1;
        recordHasContent = true;
      } else if (code === CODE_CR || code === CODE_LF) {
        if (code === CODE_CR) pendingCr = true;
        if (fieldCount > 0 || recordHasContent) {
          fieldCount += 1;
          finishRecord();
          recordDone = true;
        }
      } else {
        state = 'unquoted';
        recordHasContent = true;
      }
    } else if (state === 'unquoted') {
      if (code === delimiterCode) {
        fieldCount += 1;
        state = 'field_start';
      } else if (code === CODE_CR || code === CODE_LF) {
        if (code === CODE_CR) pendingCr = true;
        fieldCount += 1;
        finishRecord();
        recordDone = true;
        state = 'field_start';
      }
    } else if (state === 'quoted') {
      if (code === CODE_QUOTE) {
        state = 'after_quote';
      } else if (code === CODE_CR) {
        pendingCr = true;
      }
    } else {
      if (code === CODE_QUOTE) {
        state = 'quoted';
      } else if (code === delimiterCode) {
        fieldCount += 1;
        state = 'field_start';
      } else if (code === CODE_CR || code === CODE_LF) {
        if (code === CODE_CR) pendingCr = true;
        fieldCount += 1;
        finishRecord();
        recordDone = true;
        state = 'field_start';
      } else {
        state = 'unquoted';
      }
    }

    if (recordDone && (pastBudget || pastWindow || counts.length >= DETECT_MAX_RECORDS)) break;
  }

  if (cutMidRecord) {
    // A record cut by the tail allowance cannot vote on consistency. With no finished record, keep
    // the fields observed so far as provisional header evidence; with only the header finished and
    // a quoted first field still open, count one field so the truncated data row cannot confirm the
    // header's column count.
    if (counts.length === 0) {
      fieldCount += 1;
      finishRecord();
    } else if (counts.length === 1 && fieldCount === 0 && state === 'quoted') {
      fieldCount += 1;
      finishRecord();
    }
  } else if (counts.length < DETECT_MAX_RECORDS) {
    if (state === 'quoted' || state === 'unquoted' || state === 'after_quote') {
      fieldCount += 1;
      finishRecord();
    } else if (state === 'field_start' && (fieldCount > 0 || recordHasContent)) {
      fieldCount += 1;
      finishRecord();
    }
  }

  return counts;
}

function detectDelimiterFromChunks(
  source: CsvLineSource,
  sampleChunks: readonly string[],
): CsvDelimiter {
  if (sampleChunks.length === 0) return ',';

  let bestDelimiter: CsvDelimiter = ',';
  let bestRatio = -1;
  let bestFirstCount = 0;

  for (const candidate of CANDIDATE_DELIMITERS) {
    const counts = countSampleRecords(source, sampleChunks, candidate);
    if (counts.length === 0) continue;
    const first = counts[0];
    if (first < 2) continue;

    let matching = 0;
    for (const c of counts) {
      if (c === first) matching += 1;
    }
    const ratio = matching / counts.length;

    // Require multi-line samples to confirm the header column count on at least half of records
    // and at least one data row, preventing single-column headers containing ';' or '\t' from
    // being misclassified.
    if (counts.length >= 2 && (ratio < 0.5 || matching < 2)) continue;

    if (ratio > bestRatio || (ratio === bestRatio && first > bestFirstCount)) {
      bestRatio = ratio;
      bestFirstCount = first;
      bestDelimiter = candidate;
    }
  }

  return bestDelimiter;
}

export function detectCsvDelimiter(source: CsvLineSource, fileName?: string): CsvDelimiter {
  if (isTsvFileName(fileName)) return '\t';
  if (Math.max(0, source.length) === 0) return ',';
  return detectDelimiterFromChunks(source, readSampleChunks(source));
}

export function createStringLineSource(text: string): CsvLineSource {
  if (text.length === 0) {
    return {
      length: 1,
      at: () => ({ text: '' }),
    };
  }
  const starts: number[] = [0];
  for (let i = 0; i < text.length; i++) {
    if (text.charCodeAt(i) === CODE_LF && i + 1 < text.length) {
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
    delimiter = detectDelimiterFromChunks(source, cachedChunks);
  }

  if (totalLines === 0) {
    return {
      delimiter,
      headerRow: [],
      headers: [],
      rows: [],
      columnCount: 0,
      rowCount: 0,
      truncated: null,
    };
  }

  const delimiterCode = delimiter === '\t' ? CODE_TAB : delimiter.charCodeAt(0);
  const stateBox: { header: string[] | null } = { header: null };
  const rows: string[][] = [];
  let currentRecord: string[] = [];
  let currentRecordCols = 0;
  let maxObservedCols = 0;
  let field = '';
  let fieldTruncated = false;
  let truncatedCells = 0;
  const truncatedColumnsByRow = new Map<number, Set<number>>();
  let state: ParserState = 'field_start';
  let pendingCr = false;
  let recordHasContent = false;
  let bytesConsumed = 0;
  let rowTruncated = false;
  let bytesTruncated = false;

  const appendSlice = (chunk: string, start: number, end: number) => {
    if (end <= start || currentRecordCols >= maxCols || fieldTruncated) return;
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
        const row = stateBox.header === null ? 0 : rows.length + 1;
        const columns = truncatedColumnsByRow.get(row);
        if (columns) columns.add(currentRecordCols);
        else truncatedColumnsByRow.set(row, new Set([currentRecordCols]));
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
      const charBytes =
        code <= 0x7f ? 1 : code <= 0x7ff ? 2 : code >= 0xd800 && code <= 0xdfff ? 2 : 3;
      if (bytesConsumed + charBytes > maxBytes) {
        if (segStart >= 0) appendSlice(chunk, segStart, i);
        bytesTruncated = true;
        break outer;
      }
      bytesConsumed += charBytes;

      if (pendingCr) {
        pendingCr = false;
        if (code === CODE_LF) {
          if (state === 'quoted') segStart = i + 1;
          continue;
        }
      }

      if (state === 'field_start') {
        if (code === CODE_QUOTE) {
          if (currentRecordCols === 0 && !recordHasContent && !canStartAnotherRecord()) {
            break outer;
          }
          state = 'quoted';
          recordHasContent = true;
          segStart = i + 1;
        } else if (code === delimiterCode) {
          if (currentRecordCols === 0 && !recordHasContent && !canStartAnotherRecord()) {
            break outer;
          }
          pushEmptyField();
          recordHasContent = true;
        } else if (code === CODE_CR || code === CODE_LF) {
          if (code === CODE_CR) pendingCr = true;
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
        if (code === delimiterCode) {
          if (segStart >= 0) appendSlice(chunk, segStart, i);
          segStart = -1;
          pushCurrentField();
          state = 'field_start';
        } else if (code === CODE_CR || code === CODE_LF) {
          if (segStart >= 0) appendSlice(chunk, segStart, i);
          segStart = -1;
          if (code === CODE_CR) pendingCr = true;
          pushCurrentField();
          state = 'field_start';
          if (!commitRecord()) break outer;
        }
      } else if (state === 'quoted') {
        if (code === CODE_QUOTE) {
          if (segStart >= 0) appendSlice(chunk, segStart, i);
          segStart = -1;
          state = 'after_quote';
        } else if (code === CODE_CR) {
          if (segStart >= 0) appendSlice(chunk, segStart, i);
          pendingCr = true;
          appendChar('\n');
          segStart = i + 1;
        }
      } else {
        if (code === CODE_QUOTE) {
          appendChar('"');
          state = 'quoted';
          segStart = i + 1;
        } else if (code === delimiterCode) {
          pushCurrentField();
          state = 'field_start';
        } else if (code === CODE_CR || code === CODE_LF) {
          if (code === CODE_CR) pendingCr = true;
          pushCurrentField();
          state = 'field_start';
          if (!commitRecord()) break outer;
        } else {
          // Malformed trailing character after closing quote: keep scanning as unquoted text.
          state = 'unquoted';
          segStart = i;
        }
      }
    }

    if (segStart >= 0 && isInsideField(state)) {
      appendSlice(chunk, segStart, chunk.length);
    }
  }

  // Drop an incomplete tail record when byte budget stops mid-row, unless the cut happened inside
  // the header itself so the user still sees the parsed column names.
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
      headerRow: [],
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
    headerRow[i] = raw;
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
    headerRow,
    headers,
    rows,
    columnCount,
    rowCount: rows.length,
    truncated,
    truncatedColumnsByRow,
  };
}

export function parseCsvText(text: string, options?: ParseCsvOptions): ParsedCsv {
  return parseCsvLines(createStringLineSource(text), options);
}
