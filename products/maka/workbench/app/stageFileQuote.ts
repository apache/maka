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

import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import type { TextSelectionEndpoint } from 'nsh';
import type { DataTableSelection, TextViewBlock, TextViewInline } from 'nsh/base';
import { csvGridRow, type ParsedCsv } from './viewers/csvParser.ts';
import type { SpreadsheetPreviewReady } from './viewers/SpreadsheetView';
import type { WorkspaceFileTarget } from './workspaceFileState';

export type StageTextPosition = {
  readonly line: number;
  readonly column: number;
};

export type StageTextSelection = {
  readonly anchor: StageTextPosition;
  readonly head: StageTextPosition;
};

export type ExtractedFileSelection = {
  readonly text: string;
  readonly startLine: number;
  readonly endLine: number;
};

export const MAX_QUOTE_UTF8_BYTES = 4000;

function dedentBlock(raw: string): string {
  const lines = raw.split('\n');
  const indents = lines
    .filter((line) => line.trim().length > 0)
    .map((line) => line.match(/^[ \t]*/)?.[0].length ?? 0);
  const common = indents.length > 0 ? Math.min(...indents) : 0;
  return common > 0 ? lines.map((line) => line.slice(common)).join('\n') : raw;
}

const ELLIPSIS_UTF8_BYTES = 3;

function clampUtf8(raw: string, maxBytes: number): string {
  let totalBytes = 0;
  let cutEnd = 0;
  const budgetWithEllipsis = Math.max(0, maxBytes - ELLIPSIS_UTF8_BYTES);
  for (const ch of raw) {
    const cp = ch.codePointAt(0) ?? 0;
    const len = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;
    if (totalBytes + len > maxBytes) {
      return `${raw.slice(0, cutEnd).trimEnd()}…`;
    }
    totalBytes += len;
    if (totalBytes <= budgetWithEllipsis) {
      cutEnd += ch.length;
    }
  }
  return raw;
}

function comparePos(a: StageTextPosition, b: StageTextPosition): number {
  return a.line !== b.line ? a.line - b.line : a.column - b.column;
}

export function extractEditorSelection(
  fullText: string | (() => string),
  selection: StageTextSelection | undefined,
  cache?: { current?: { text: string; lines: string[] } },
): ExtractedFileSelection | null {
  const order = selection ? comparePos(selection.anchor, selection.head) : 0;
  if (!selection || order === 0) {
    if (cache) delete cache.current;
    return null;
  }
  const start = order < 0 ? selection.anchor : selection.head;
  const end = order < 0 ? selection.head : selection.anchor;

  const text = typeof fullText === 'string' ? fullText : fullText();
  const lines = cache?.current?.text === text ? cache.current.lines : text.split(/\r\n|\r|\n/);
  if (cache && cache.current?.lines !== lines) cache.current = { text, lines };
  if (lines.length === 0) return null;

  const startLine = Math.max(0, Math.min(start.line, lines.length - 1));
  const rawEndLine = Math.max(startLine, Math.min(end.line, lines.length - 1));
  const startCol = Math.max(0, Math.min(start.column, lines[startLine]!.length));
  const endCol = Math.max(0, Math.min(end.column, lines[rawEndLine]!.length));

  let snippet: string;
  if (startLine === rawEndLine) {
    snippet = lines[startLine]!.slice(startCol, endCol);
  } else {
    const parts: string[] = [lines[startLine]!.slice(startCol)];
    for (let i = startLine + 1; i < rawEndLine; i++) parts.push(lines[i]!);
    if (endCol > 0) parts.push(lines[rawEndLine]!.slice(0, endCol));
    snippet = parts.join('\n');
  }

  if (!snippet.trim()) return null;

  const endLine = rawEndLine > startLine && endCol === 0 ? rawEndLine - 1 : rawEndLine;
  const normalized = clampUtf8(dedentBlock(snippet).trimEnd(), MAX_QUOTE_UTF8_BYTES);
  if (!normalized.trim()) return null;

  return { text: normalized, startLine, endLine };
}

export function buildStageFileQuote(options: {
  readonly fileRef: string;
  readonly title: string;
  readonly isAttachment?: boolean;
  readonly selection?: ExtractedFileSelection | null;
  readonly fileLabel: string;
  readonly attachmentLabel: string;
}): QuoteRef {
  const fileRef = options.fileRef.trim() || options.title.trim();
  const selection = options.selection;
  if (selection && selection.text.trim()) {
    const start1 = selection.startLine + 1;
    const end1 = selection.endLine + 1;
    const lineTag = start1 === end1 ? `L${start1}` : `L${start1}-L${end1}`;
    return {
      label: `${fileRef}#${lineTag}`,
      text: selection.text,
    };
  }
  const label =
    options.title.trim() && options.title.trim() !== fileRef
      ? options.title.trim()
      : options.isAttachment
        ? options.attachmentLabel
        : options.fileLabel;
  return {
    label,
    text: fileRef,
  };
}

export type TableRange = {
  firstRow: number;
  lastRow: number;
  columns: number[];
  address: string;
};

export function selectionQuoteSource(
  { title, path }: Pick<WorkspaceFileTarget, 'title' | 'path'>,
  attachmentLabel: string,
): string {
  if ('bytesBase64' in path) return title;
  const name = title.split(/[\\/]/).pop() || title;
  return 'absolute' in path ? name : `${name} · ${attachmentLabel}`;
}

export function workbookRange(
  selection: DataTableSelection | null,
  headers: readonly string[],
  order: readonly number[] | null,
): TableRange | null {
  if (selection?.row == null || selection.column == null) return null;
  const { row, column, range } = selection;
  const start = range?.start ?? { row, column };
  const end = range?.end ?? start;
  const firstRow = Math.min(start.row, end.row);
  const lastRow = Math.max(start.row, end.row);
  const a = order ? order.indexOf(start.column) : start.column;
  const b = order ? order.indexOf(end.column) : end.column;
  const left = Math.min(a, b);
  const right = Math.max(a, b);
  if (left < 0 || right >= headers.length) return null;
  const columns = order
    ? order.slice(left, right + 1)
    : Array.from({ length: right - left + 1 }, (_, i) => left + i);
  const rows = firstRow === lastRow ? String(firstRow + 1) : `${firstRow + 1}–${lastRow + 1}`;
  const contiguous = columns.every((c, i) => c === columns[0] + i);
  const first = headers[columns[0]] + (firstRow + 1);
  const last = headers[columns[columns.length - 1]] + (lastRow + 1);
  const address = contiguous
    ? first === last
      ? first
      : `${first}:${last}`
    : `${columns.map((c) => headers[c]).join(',')} · ${rows}`;
  return { firstRow, lastRow, columns, address };
}

type TableQuoteResult =
  | { kind: 'ready'; quote: QuoteRef; truncated: boolean }
  | { kind: 'missing' | 'tooLarge' };

function quoteString(value: string): string {
  return JSON.stringify(value).replaceAll('[', '\\u005b');
}

export function validExcerpt(text: string): boolean {
  return (
    text.length <= MAX_QUOTE_UTF8_BYTES &&
    !!text.trim() &&
    new TextEncoder().encode(text).length <= MAX_QUOTE_UTF8_BYTES
  );
}

function excerptLabel(source: string, suffix: string): string {
  const file = source.replace(/[\r\n]+/g, ' ');
  const extension = file.match(/\.(?:docx|pdf)$/i)?.[0] ?? '';
  const stem = file.slice(0, file.length - extension.length);
  return (
    clampUtf8(stem, 64 - extension.length - new TextEncoder().encode(suffix).length) +
    extension +
    suffix
  );
}

export function buildDocxQuote(source: string, text: string): QuoteRef | null {
  return validExcerpt(text) ? { label: excerptLabel(source, ''), text } : null;
}

export function buildPdfQuote(source: string, pageLabel: string, text: string): QuoteRef {
  return { label: excerptLabel(source, ' · ' + pageLabel), text };
}

// NSH searchMatches counts inline code and other non-text runs but leaves them unmarked.
function markable(run: TextViewInline): boolean {
  return (
    run.type === 'text' ||
    run.type === 'break' ||
    ('content' in run && run.type !== 'custom' && run.content.every(markable))
  );
}

// NSH skips U+FFFC on copy. Web merges boundary breaks and can omit trailing spaces.
const unreliableCopyOffset = /[\r\uFFFC]|^\n|\n$|[ \t](?:[\n\t]|$)/;

export function docxTextMap(
  title: string,
  paragraphs: readonly string[],
  blocks: readonly TextViewBlock[],
  terminal = false,
) {
  const offset = title ? title.length + 2 : 0;
  const parts = title ? [title, '\n\n'] : [];
  const rows: {
    index: number;
    start: number;
    end: number;
    mapping: 'unknown' | 'copyOnly' | 'highlight';
    table: boolean;
  }[] = [];
  let cursor = offset;
  for (const [index, block] of blocks.entries()) {
    if (cursor > offset) {
      parts.push('\n\n');
      cursor += 2;
    }
    const paragraph = paragraphs[index]!;
    parts.push(paragraph);
    const table = block.type === 'table';
    // NSH terminal table borders can count as list markers in the copied prefix.
    const markableBlock =
      ((block.type === 'paragraph' || block.type === 'heading') && block.content.every(markable)) ||
      (table &&
        !terminal &&
        block.head.length >= 2 &&
        block.head.every((cell) => cell.content.every(markable)) &&
        (block.rows ?? []).every((row) => row.every((cell) => cell.content.every(markable))) &&
        paragraph.split('\n').every((line) => {
          const cells = line.split('\t');
          return cells.length === block.head.length && cells.every(Boolean);
        }));
    const end = cursor + paragraph.length;
    // NSH terminal headings flatten inline styles, including search matches, to plain text.
    const mapping =
      !markableBlock || unreliableCopyOffset.test(paragraph)
        ? 'unknown'
        : terminal && block.type === 'heading'
          ? 'copyOnly'
          : 'highlight';
    // NSH terminal lists skip rules, while searchMatches still counts their separators.
    if (!terminal || block.type !== 'rule')
      rows.push({ index, start: cursor, end, mapping, table });
    cursor = end;
  }
  return {
    plain: parts.join(''),
    offset,
    titleLength: title.length,
    exactTitle: !unreliableCopyOffset.test(title),
    rows,
    count: blocks.length,
  };
}

export type DocxSelection = {
  text: string;
  start?: number;
  anchor?: TextSelectionEndpoint;
  focus?: TextSelectionEndpoint;
  firstBlock?: number | null;
  lastBlock?: number | null;
  webWindow?: 'stable' | 'recycled';
};

export function docxQuoteRanges(
  map: ReturnType<typeof docxTextMap>,
  { text, start, anchor, focus, firstBlock, lastBlock, webWindow }: DocxSelection,
) {
  const none = { title: [], body: [] };
  const { plain, offset, titleLength, rows } = map;
  // NSH gives the fixed title no row key. Only the body TextView recycles its blocks.
  if (!anchor && !focus && start !== undefined && start < titleLength) {
    const end = start + text.length;
    if (end > titleLength) {
      // Web Select All can join the fixed title to a body missing its first rows.
      if (firstBlock !== 0) return null;
    } else if (Number.isSafeInteger(start) && start >= 0 && plain.startsWith(text, start)) {
      if (map.exactTitle) return { title: [{ start, end }], body: [] };
      if (!unreliableCopyOffset.test(plain.slice(0, end))) return none;
    }
  }
  if (webWindow === 'recycled') return null;
  const entire = firstBlock === 0 && lastBlock === map.count - 1;
  // NSH copies only one line break next to a multi-cell table row.
  const lines = (s: string) => s.replaceAll('\n\n', '\n');
  // NSH virtualizes TextView blocks. Copy offsets skip recycled rows and a
  // Shift-selection can retain both endpoints while losing the text between.
  const position = (end: TextSelectionEndpoint) => {
    const row = rows[Number(end.key)];
    return row && row.mapping !== 'unknown' && end.offset >= 0 && row.start + end.offset <= row.end
      ? row.start + end.offset
      : undefined;
  };
  let end: number;
  if (anchor || focus) {
    const visible = (endpoint?: TextSelectionEndpoint) => {
      if (!endpoint) return firstBlock === 0;
      const index = rows[Number(endpoint.key)]?.index;
      return (
        index !== undefined &&
        firstBlock != null &&
        lastBlock != null &&
        firstBlock <= index &&
        index <= lastBlock
      );
    };
    const complete = entire || anchor?.key === focus?.key || (visible(anchor) && visible(focus));
    const a = anchor ? position(anchor) : start;
    const b = focus ? position(focus) : start;
    if (
      a === undefined ||
      b === undefined ||
      (!anchor && a >= titleLength) ||
      (!focus && b >= titleLength)
    ) {
      return complete ? none : null;
    }
    start = Math.min(a, b);
    end = Math.max(a, b);
    if (plain.startsWith('\n\n', start)) start += 2;
    if (plain.slice(end - 2, end) === '\n\n') end -= 2;
    const expected = plain.slice(start, end);
    if (expected !== text) {
      return complete || lines(expected) === lines(text) ? none : null;
    }
  } else {
    if (!entire && webWindow !== 'stable' && text.includes('\n')) {
      if (firstBlock == null || lastBlock == null) return null;
      const from = firstBlock === 0 ? 0 : rows[firstBlock]?.start;
      const to = rows[lastBlock]?.end;
      if (
        from === undefined ||
        to === undefined ||
        !lines(plain.slice(from, to)).includes(lines(text))
      )
        return null;
    }
    if (firstBlock !== 0 || start === undefined || !Number.isSafeInteger(start) || start < 0)
      return none;
    let afterTable = false;
    for (const row of rows) {
      if (row.start > start + 1) break;
      if (row.mapping === 'unknown') return none;
      if (afterTable || (row.table && row.start > 0 && start >= plain.indexOf('\t', row.start)))
        start++;
      afterTable = row.table;
    }
    end = start + text.length;
    if ((!rows.length && end > titleLength) || plain.slice(start, end) !== text) return none;
  }
  if (!map.exactTitle && (!anchor || !focus)) return none;
  if (rows.some((row) => row.mapping !== 'highlight' && row.start < end && row.end > start))
    return none;
  return {
    title: start < titleLength ? [{ start, end: Math.min(end, titleLength) }] : [],
    body: end > offset ? [{ start: Math.max(start - offset, 0), end: end - offset }] : [],
  };
}

type TableData =
  | ParsedCsv
  | {
      active: SpreadsheetPreviewReady;
      cached: Iterable<SpreadsheetPreviewReady>;
    };

function tableRowReader(table: TableData, columns: readonly number[]) {
  if (!('active' in table)) {
    return (r: number) => {
      const shortened = table.truncatedColumnsByRow?.get(r);
      return {
        values: csvGridRow(table, r),
        truncated: !!shortened && columns.some((c) => shortened.has(c)),
      };
    };
  }
  const { active, cached } = table;
  const pages = [active];
  for (const page of cached) {
    if (
      page !== active &&
      page.version === active.version &&
      page.activeSheet === active.activeSheet
    )
      pages.push(page);
  }
  return (r: number) => {
    const page = pages.find((p) => r >= p.rowOffset && r < p.rowOffset + p.rows.length);
    if (!page) return;
    return { values: page.rows[r - page.rowOffset], truncated: page.cellsTruncated };
  };
}

function tableSourceLabel(file: string, encoder: TextEncoder): string {
  const bytes = encoder.encode(file);
  if (bytes.length <= 64) return file;

  let hash = 0x811c9dc5;
  for (const byte of bytes) hash = Math.imul(hash ^ byte, 0x01000193);
  const tag = ' · ' + (hash >>> 0).toString(16).padStart(8, '0');
  const budget = 64 - encoder.encode(tag).length;
  const parts = file.split(/\/|\\\\/);
  let tail = '';
  for (let i = parts.length - 1; i > 0; i--) {
    const next = '/' + parts[i]! + tail;
    if (ELLIPSIS_UTF8_BYTES + encoder.encode(next).length > budget) break;
    tail = next;
  }
  if (tail) return '…' + tail + tag;

  const name = parts.at(-1)!;
  const extension = name.match(/\.(?:xlsx|xlsm|xls|xlsb|ods|csv|tsv)$/i)?.[0] ?? '';
  const stem = name.slice(0, name.length - extension.length);
  return clampUtf8(stem, budget - extension.length) + extension + tag;
}

export function buildTableQuote(
  range: TableRange,
  table: TableData,
  source: string,
  previewLabel: string,
  truncatedLabel: string,
): TableQuoteResult {
  const { firstRow, lastRow, columns, address } = range;
  const height = lastRow - firstRow + 1;
  const tooLarge = { kind: 'tooLarge' } as const;
  if (height * (3 * columns.length + 4) > MAX_QUOTE_UTF8_BYTES) return tooLarge;
  const encoder = new TextEncoder();
  const sheet = 'active' in table ? [quoteString(table.active.activeSheet).slice(1, -1)] : [];
  const separator = ' · ';
  const header = [...sheet, address, previewLabel].join(separator);
  let remaining = MAX_QUOTE_UTF8_BYTES - encoder.encode(header).length;
  let warning = '';
  const lines = [header];
  const rowAt = tableRowReader(table, columns);
  const encodeRow = (r: number, prefix: string) => {
    const row = rowAt(r);
    if (!row?.values) return { kind: 'missing' } as const;
    if (row.truncated && !warning) {
      warning = separator + truncatedLabel;
      remaining -= encoder.encode(warning).length;
    }
    remaining -= encoder.encode(prefix).length + columns.length + 1;
    const values: string[] = [];
    for (const c of columns) {
      const value = row.values[c];
      if (value === undefined) return { kind: 'missing' } as const;
      if (value.length + 2 > remaining) return tooLarge;
      const encoded = quoteString(value);
      remaining -= encoder.encode(encoded).length;
      if (remaining < 0) return tooLarge;
      values.push(encoded);
    }
    return prefix + '[' + values.join(',') + ']';
  };
  if ('headerRow' in table && firstRow > 0) {
    const headings = encodeRow(0, separator);
    if (typeof headings !== 'string') return headings;
    lines[0] = [address + headings, previewLabel].join(separator);
  }
  for (let r = firstRow; r <= lastRow; r++) {
    const line = encodeRow(r, `\n${r + 1} `);
    if (typeof line !== 'string') return line;
    lines.push(line);
  }
  lines[0] += warning;
  const file = quoteString(source).slice(1, -1);
  const label = [address, ...sheet, file].join(separator);
  return {
    kind: 'ready',
    truncated: !!warning,
    quote: {
      label: encoder.encode(label).length <= 64 ? label : tableSourceLabel(file, encoder),
      text: lines.join(''),
    },
  };
}
