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

const MAX_QUOTE_UTF8_BYTES = 4000;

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
  fullText: string,
  selection: StageTextSelection | undefined,
): ExtractedFileSelection | null {
  if (!selection) return null;
  const order = comparePos(selection.anchor, selection.head);
  if (order === 0) return null;
  const start = order < 0 ? selection.anchor : selection.head;
  const end = order < 0 ? selection.head : selection.anchor;

  const lines = fullText.split(/\r\n|\r|\n/);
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
