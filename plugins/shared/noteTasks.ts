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

import { dailyNoteIdForDate, type DailyNoteClient, type DailyNoteDocument } from './dailyNote.ts';

export const DEFAULT_TASK_SCAN_CONCURRENCY = 6;

export interface LineChunk {
  readonly text: string;
  readonly eol: string;
}

export interface ParsedMarkdownTask {
  readonly lineIndex: number;
  readonly checked: boolean;
  readonly text: string;
  readonly indent: string;
  readonly depth: number;
  readonly marker: '-' | '*' | '+';
  readonly rawLine: string;
  readonly occurrenceIndex: number;
}

export interface TaskToggleTarget {
  readonly lineIndex: number;
  readonly rawLine: string;
  readonly occurrenceIndex?: number;
}

export type ToggleTaskResult =
  | {
      readonly ok: true;
      readonly changed: boolean;
      readonly content: string;
      readonly lineIndex: number;
    }
  | {
      readonly ok: false;
      readonly reason: 'not_found' | 'ambiguous';
    };

export type TaskMutationResult =
  | { readonly ok: true; readonly note: DailyNoteDocument }
  | { readonly ok: false; readonly reason: 'not_found' | 'ambiguous' | 'conflict' };

export type TaskCompletionFilter = 'open' | 'all' | 'done';

export interface TaskSourceNote {
  readonly id: string;
  readonly title: string;
  readonly uri: string;
  readonly status?: string | null;
  readonly priority?: string | null;
  readonly tags: readonly string[];
  readonly revision: string;
  readonly updatedAt: number;
}

export interface AggregatedCheckboxTask {
  readonly kind: 'checkbox';
  readonly key: string;
  readonly noteId: string;
  readonly noteTitle: string;
  readonly noteUri: string;
  readonly noteRevision: string;
  readonly noteUpdatedAt: number;
  readonly noteStatus?: string | null;
  readonly notePriority?: string | null;
  readonly noteTags: readonly string[];
  readonly isToday: boolean;
  readonly lineIndex: number;
  readonly occurrenceIndex: number;
  readonly rawLine: string;
  readonly indent: string;
  readonly depth: number;
  readonly marker: '-' | '*' | '+';
  readonly checked: boolean;
  readonly text: string;
}

export interface AggregatedNoteTask {
  readonly kind: 'note';
  readonly key: string;
  readonly noteId: string;
  readonly title: string;
  readonly uri: string;
  readonly revision: string;
  readonly updatedAt: number;
  readonly status: 'todo' | 'in-progress';
  readonly priority?: string | null;
  readonly tags: readonly string[];
  readonly isToday: boolean;
}

export interface DualTaskFilter {
  readonly completion?: TaskCompletionFilter;
  readonly query?: string;
  readonly priority?: string | null;
  readonly tag?: string | null;
}

export interface DualTaskGroups {
  readonly todayNoteId: string;
  readonly todayTasks: readonly AggregatedCheckboxTask[];
  readonly otherTasks: readonly AggregatedCheckboxTask[];
  readonly taskNotes: readonly AggregatedNoteTask[];
  readonly openCheckboxCount: number;
  readonly completedCheckboxCount: number;
  readonly taskNotesCount: number;
  readonly totalOpenCount: number;
}

const CHECKBOX_LINE_RE = /^([ \t]*)([-*+])([ \t]+)\[([ xX])\]([ \t]+)(.*)$/;
const TOGGLE_LINE_RE = /^([ \t]*[-*+][ \t]+\[)([ xX])(\][ \t]+.*)$/;
const BACKTICK_FENCE_OPEN_RE = /^[ \t]*(`{3,})([^`]*)$/;
const TILDE_FENCE_OPEN_RE = /^[ \t]*(~{3,})(.*)$/;
const FENCE_CLOSE_RE = /^[ \t]*(`+|~+)[ \t]*$/;

/** Split text into lines while preserving exact line endings (`\r\n`, `\n`, or empty). */
export function splitLinesWithEol(text: string): LineChunk[] {
  if (!text) return [];
  const matches = text.match(/[^\r\n]*(?:\r?\n|$)/g) ?? [];
  const out: LineChunk[] = [];
  for (let i = 0; i < matches.length; i += 1) {
    const chunk = matches[i]!;
    if (i === matches.length - 1 && chunk === '') break;
    if (chunk.endsWith('\r\n')) {
      out.push({ text: chunk.slice(0, -2), eol: '\r\n' });
    } else if (chunk.endsWith('\n')) {
      out.push({ text: chunk.slice(0, -1), eol: '\n' });
    } else {
      out.push({ text: chunk, eol: '' });
    }
  }
  return out;
}

function indentDepth(indent: string): number {
  let width = 0;
  for (let i = 0; i < indent.length; i += 1) {
    width += indent[i] === '\t' ? 2 : 1;
  }
  return Math.floor(width / 2);
}

function findFrontmatterCloseLineIndex(lines: readonly LineChunk[]): number {
  if (lines.length < 2) return -1;
  const firstText = lines[0]!.text.replace(/^\uFEFF/, '');
  if (firstText !== '---') return -1;
  for (let i = 1; i < lines.length; i += 1) {
    const clean = lines[i]!.text;
    if (clean === '---' || clean === '...') {
      return i;
    }
  }
  return -1;
}

/**
 * Parse Markdown checkbox tasks (`- [ ]`, `- [x]`, `* [ ]`, `+ [ ]`, including indented
 * items) while strictly skipping YAML frontmatter and fenced code blocks (``` / ~~~).
 */
export function parseMarkdownTasks(markdown: string): ParsedMarkdownTask[] {
  if (!markdown) return [];
  const lines = splitLinesWithEol(markdown);
  if (lines.length === 0) return [];

  const fmClose = findFrontmatterCloseLineIndex(lines);
  const startLine = fmClose >= 0 ? fmClose + 1 : 0;

  let activeFence: { char: '`' | '~'; length: number } | null = null;
  const rawLineCounts = new Map<string, number>();
  const tasks: ParsedMarkdownTask[] = [];

  for (let i = startLine; i < lines.length; i += 1) {
    const rawLine = i === 0 ? lines[i]!.text.replace(/^\uFEFF/, '') : lines[i]!.text;

    if (activeFence !== null) {
      const closeMatch = FENCE_CLOSE_RE.exec(rawLine);
      if (closeMatch) {
        const seq = closeMatch[1]!;
        if (seq[0] === activeFence.char && seq.length >= activeFence.length) {
          activeFence = null;
        }
      }
      continue;
    }

    const btOpen = BACKTICK_FENCE_OPEN_RE.exec(rawLine);
    if (btOpen) {
      activeFence = { char: '`', length: btOpen[1]!.length };
      continue;
    }
    const tildeOpen = TILDE_FENCE_OPEN_RE.exec(rawLine);
    if (tildeOpen) {
      activeFence = { char: '~', length: tildeOpen[1]!.length };
      continue;
    }

    const match = CHECKBOX_LINE_RE.exec(rawLine);
    if (!match) continue;
    const text = match[6]!.trim();
    if (!text) continue;

    const indent = match[1]!;
    const marker = match[2]! as '-' | '*' | '+';
    const checkChar = match[4]!;
    const occurrenceIndex = rawLineCounts.get(rawLine) ?? 0;
    rawLineCounts.set(rawLine, occurrenceIndex + 1);

    tasks.push({
      lineIndex: i,
      checked: checkChar === 'x' || checkChar === 'X',
      text,
      indent,
      depth: indentDepth(indent),
      marker,
      rawLine,
      occurrenceIndex,
    });
  }

  return tasks;
}

function replaceCheckboxChar(rawLine: string, checked: boolean): string | null {
  const match = TOGGLE_LINE_RE.exec(rawLine);
  if (!match) return null;
  return `${match[1]}${checked ? 'x' : ' '}${match[3]}`;
}

/**
 * Safely toggle a specific checkbox task in Markdown while preserving exact indentation,
 * bullet marker, surrounding whitespace, and CRLF/LF line endings.
 * Guards against line-offset drift and duplicate-line ambiguity.
 */
export function toggleTaskInMarkdown(
  markdown: string,
  target: TaskToggleTarget,
  nextChecked: boolean,
): ToggleTaskResult {
  const lines = splitLinesWithEol(markdown);
  const tasks = parseMarkdownTasks(markdown);
  const desiredLine = replaceCheckboxChar(target.rawLine, nextChecked);
  if (desiredLine === null) {
    return { ok: false, reason: 'not_found' };
  }

  // 1. Exact line index + exact rawLine match.
  let chosen = tasks.find(
    (task) => task.lineIndex === target.lineIndex && task.rawLine === target.rawLine,
  );

  // 2. Idempotent check: already toggled at the same line index.
  if (!chosen) {
    const alreadyAtLine = tasks.find(
      (task) => task.lineIndex === target.lineIndex && task.rawLine === desiredLine,
    );
    if (alreadyAtLine) {
      return { ok: true, changed: false, content: markdown, lineIndex: alreadyAtLine.lineIndex };
    }
  }

  // 3. Relocate by exact rawLine when lines shifted above/below (e.g. conflict retry).
  if (!chosen) {
    const exactMatches = tasks.filter((task) => task.rawLine === target.rawLine);
    if (exactMatches.length === 1) {
      chosen = exactMatches[0]!;
    } else if (exactMatches.length > 1) {
      return { ok: false, reason: 'ambiguous' };
    }
  }

  // 4. Idempotent check across shifted lines when unambiguous.
  if (!chosen) {
    const alreadyMatches = tasks.filter((task) => task.rawLine === desiredLine);
    if (alreadyMatches.length === 1) {
      return {
        ok: true,
        changed: false,
        content: markdown,
        lineIndex: alreadyMatches[0]!.lineIndex,
      };
    }
    return { ok: false, reason: 'not_found' };
  }

  const nextLine = replaceCheckboxChar(chosen.rawLine, nextChecked);
  if (nextLine === null) {
    return { ok: false, reason: 'not_found' };
  }
  if (nextLine === chosen.rawLine) {
    return { ok: true, changed: false, content: markdown, lineIndex: chosen.lineIndex };
  }

  const lineEntry = lines[chosen.lineIndex]!;
  const hasBom = chosen.lineIndex === 0 && lineEntry.text.startsWith('\uFEFF');
  const updatedText = hasBom ? `\uFEFF${nextLine}` : nextLine;
  const nextLines = lines.map((entry, idx) =>
    idx === chosen.lineIndex ? { text: updatedText, eol: entry.eol } : entry,
  );
  return {
    ok: true,
    changed: true,
    content: nextLines.map((entry) => entry.text + entry.eol).join(''),
    lineIndex: chosen.lineIndex,
  };
}

// ---------------------------------------------------------------------------
// Lossless YAML frontmatter status updater (mirrors markdownCodec semantics)
// ---------------------------------------------------------------------------

const YAML_BLOCK_SCALAR_RE = /^[|>](?:[+-][1-9]?|[1-9][+-]?)?$/;
const YAML_RESERVED_LITERAL_RE = /^(?:true|false|yes|no|on|off|null|~)$/i;
const YAML_UNSAFE_SCALAR_RE = /[\r\n\t:#\[\]{},&*!|>'"%@`\\]/;

function isQuoteTokenBoundary(text: string, idx: number): boolean {
  if (idx === 0) return true;
  const prev = text[idx - 1]!;
  return (
    prev === ' ' ||
    prev === '\t' ||
    prev === ',' ||
    prev === '[' ||
    prev === ']' ||
    prev === '{' ||
    prev === '}' ||
    prev === ':'
  );
}

function splitYamlInlineComment(valuePart: string): { value: string; comment: string } {
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < valuePart.length; i += 1) {
    const ch = valuePart[i]!;
    if (inSingle) {
      if (ch === "'") {
        if (valuePart[i + 1] === "'") i += 1;
        else inSingle = false;
      }
      continue;
    }
    if (inDouble) {
      if (ch === '\\') {
        i += 1;
        continue;
      }
      if (ch === '"') inDouble = false;
      continue;
    }
    if (ch === "'" && isQuoteTokenBoundary(valuePart, i)) {
      inSingle = true;
      continue;
    }
    if (ch === '"' && isQuoteTokenBoundary(valuePart, i)) {
      inDouble = true;
      continue;
    }
    if (ch === '#' && (i === 0 || valuePart[i - 1] === ' ' || valuePart[i - 1] === '\t')) {
      let start = i;
      while (start > 0 && (valuePart[start - 1] === ' ' || valuePart[start - 1] === '\t')) {
        start -= 1;
      }
      return { value: valuePart.slice(0, start), comment: valuePart.slice(start) };
    }
  }
  return { value: valuePart.trimEnd(), comment: '' };
}

function formatInlineComment(comment: string): string {
  if (!comment) return '';
  return /^[ \t]/.test(comment) ? comment : ` ${comment}`;
}

function formatYamlScalar(value: string): string {
  const needsQuotes =
    value.length === 0 ||
    /^\s|\s$/.test(value) ||
    YAML_UNSAFE_SCALAR_RE.test(value) ||
    /^[-?](?:\s|$)/.test(value) ||
    YAML_RESERVED_LITERAL_RE.test(value);
  if (!needsQuotes) return value;
  const escaped = value
    .replace(/\\/g, '\\\\')
    .replace(/"/g, '\\"')
    .replace(/\r/g, '\\r')
    .replace(/\n/g, '\\n')
    .replace(/\t/g, '\\t');
  return `"${escaped}"`;
}

function hasUnclosedQuote(raw: string): "'" | '"' | null {
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]!;
    if (inSingle) {
      if (ch === "'") {
        if (raw[i + 1] === "'") i += 1;
        else inSingle = false;
      }
    } else if (inDouble) {
      if (ch === '\\') i += 1;
      else if (ch === '"') inDouble = false;
    } else if (ch === "'" && isQuoteTokenBoundary(raw, i)) {
      inSingle = true;
    } else if (ch === '"' && isQuoteTokenBoundary(raw, i)) {
      inDouble = true;
    }
  }
  return inSingle ? "'" : inDouble ? '"' : null;
}

function isTopLevelYamlKeyLine(text: string): boolean {
  if (!text || /^[ \t#]/.test(text)) return false;
  return /^[A-Za-z0-9_-]+[ \t]*:(?:[ \t]|$)/.test(text);
}

/**
 * Update or insert top-level `status:` in YAML frontmatter without disturbing body text,
 * comments, other fields, BOM, `---`/`...` delimiters, or CRLF/LF line endings.
 */
export function updateFrontmatterStatusSafe(markdown: string, nextStatus: string | null): string {
  const bom = markdown.startsWith('\uFEFF') ? '\uFEFF' : '';
  const withoutBom = bom ? markdown.slice(1) : markdown;
  const eol = withoutBom.includes('\r\n') ? '\r\n' : '\n';
  const clean = nextStatus === null ? null : nextStatus.trim() || null;

  const openMatch = /^---(\r?\n)/.exec(withoutBom);
  if (!openMatch) {
    if (clean === null) return markdown;
    const rendered = formatYamlScalar(clean);
    if (!withoutBom) return `${bom}---${eol}status: ${rendered}${eol}---${eol}`;
    if (withoutBom.startsWith('\r\n') || withoutBom.startsWith('\n')) {
      return `${bom}---${eol}status: ${rendered}${eol}---${eol}${withoutBom}`;
    }
    return `${bom}---${eol}status: ${rendered}${eol}---${eol}${eol}${withoutBom}`;
  }

  const openEol = openMatch[1]!;
  let pos = openMatch[0].length;
  let closeStart = -1;
  let closeDelim: '---' | '...' = '---';
  let afterCloseEol = '';
  let bodyStart = withoutBom.length;

  while (pos <= withoutBom.length) {
    const nl = withoutBom.indexOf('\n', pos);
    const lineEnd = nl === -1 ? withoutBom.length : nl;
    const hasCr = lineEnd > pos && withoutBom[lineEnd - 1] === '\r';
    const cleanLine = withoutBom.slice(pos, hasCr ? lineEnd - 1 : lineEnd);
    const nextPos = nl === -1 ? withoutBom.length : nl + 1;
    if (cleanLine === '---' || cleanLine === '...') {
      closeStart = pos;
      closeDelim = cleanLine;
      afterCloseEol = nl === -1 ? '' : hasCr ? '\r\n' : '\n';
      bodyStart = nextPos;
      break;
    }
    if (nl === -1) break;
    pos = nextPos;
  }

  if (closeStart === -1) {
    if (clean === null) return markdown;
    const rendered = formatYamlScalar(clean);
    return `${bom}---${eol}status: ${rendered}${eol}---${eol}${eol}${withoutBom}`;
  }

  const innerRaw = withoutBom.slice(openMatch[0].length, closeStart);
  const body = withoutBom.slice(bodyStart);

  if (innerRaw.length === 0) {
    if (clean === null) return markdown;
    return `${bom}---${openEol}status: ${formatYamlScalar(clean)}${openEol}${closeDelim}${afterCloseEol}${body}`;
  }

  const lines = splitLinesWithEol(innerRaw);
  const beforeCloseEol = lines[lines.length - 1]!.eol || openEol;

  const spans: { startIdx: number; endIdx: number; keyName: string; comment: string }[] = [];
  for (let i = 0; i < lines.length; i += 1) {
    const lineText = lines[i]!.text;
    if (!lineText || /^[ \t#]/.test(lineText)) continue;
    const match = /^([A-Za-z0-9_-]+)[ \t]*:(.*)$/.exec(lineText);
    if (!match) continue;
    const keyName = match[1]!;
    const afterColon = match[2]!;
    if (afterColon.length > 0 && afterColon[0] !== ' ' && afterColon[0] !== '\t') continue;
    if (keyName.toLowerCase() !== 'status') continue;

    const rest = afterColon.replace(/^[ \t]+/, '');
    const { value: rawValue, comment } = splitYamlInlineComment(rest);
    let endIdx = i;
    const trimmed = rawValue.trim();

    if (YAML_BLOCK_SCALAR_RE.test(trimmed)) {
      while (endIdx + 1 < lines.length) {
        const nextText = lines[endIdx + 1]!.text;
        if (nextText.trim() === '' || /^[ \t]+/.test(nextText)) endIdx += 1;
        else break;
      }
    } else if (trimmed === '') {
      while (endIdx + 1 < lines.length) {
        const nextText = lines[endIdx + 1]!.text;
        if (nextText.trim() === '' || /^[ \t]+/.test(nextText)) endIdx += 1;
        else break;
      }
    } else {
      let acc = rawValue;
      let unclosed = hasUnclosedQuote(acc);
      while (endIdx + 1 < lines.length) {
        const nextText = lines[endIdx + 1]!.text;
        if (isTopLevelYamlKeyLine(nextText)) break;
        if (unclosed) {
          if (nextText.trim() !== '' && !/^[ \t]/.test(nextText)) break;
          endIdx += 1;
          acc += `\n${nextText}`;
          unclosed = hasUnclosedQuote(acc);
        } else if (/^[ \t]+/.test(nextText)) {
          if (nextText.trim().startsWith('#')) break;
          endIdx += 1;
        } else {
          break;
        }
      }
    }

    spans.push({ startIdx: i, endIdx, keyName, comment });
    i = endIdx;
  }

  if (spans.length > 0) {
    const lastSpan = spans[spans.length - 1]!;
    const dropSet = new Set<number>();
    for (const span of spans) {
      if (clean !== null && span === lastSpan) continue;
      for (let idx = span.startIdx; idx <= span.endIdx; idx += 1) dropSet.add(idx);
    }

    const nextLines: { text: string; eol: string }[] = [];
    for (let i = 0; i < lines.length; i += 1) {
      if (dropSet.has(i)) continue;
      if (clean !== null && i === lastSpan.startIdx) {
        nextLines.push({
          text: `${lastSpan.keyName}: ${formatYamlScalar(clean)}${formatInlineComment(lastSpan.comment)}`,
          eol: lines[lastSpan.endIdx]!.eol,
        });
        i = lastSpan.endIdx;
        continue;
      }
      nextLines.push({ ...lines[i]! });
    }

    if (nextLines.length === 0) {
      return `${bom}---${openEol}${closeDelim}${afterCloseEol}${body}`;
    }
    nextLines[nextLines.length - 1] = {
      text: nextLines[nextLines.length - 1]!.text,
      eol: '',
    };
    const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
    return `${bom}---${openEol}${rebuilt}${beforeCloseEol}${closeDelim}${afterCloseEol}${body}`;
  }

  if (clean === null) return markdown;
  const nextLines = lines.map((l) => ({ ...l }));
  if (nextLines.length > 0 && !nextLines[nextLines.length - 1]!.eol) {
    nextLines[nextLines.length - 1]!.eol = openEol;
  }
  nextLines.push({ text: `status: ${formatYamlScalar(clean)}`, eol: '' });
  const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
  return `${bom}---${openEol}${rebuilt}${beforeCloseEol}${closeDelim}${afterCloseEol}${body}`;
}

// ---------------------------------------------------------------------------
// Optimistic-lock mutations with single conflict retry
// ---------------------------------------------------------------------------

/**
 * Toggle a checkbox task in a note using optimistic concurrency (`expectedRevision`).
 * On `conflict`, re-locates the task in the latest revision and retries once.
 */
export async function toggleTaskWithRetry(
  client: Pick<DailyNoteClient, 'read' | 'edit'>,
  noteId: string,
  target: TaskToggleTarget,
  nextChecked: boolean,
): Promise<TaskMutationResult> {
  const doc = await client.read(noteId);
  if (!doc) return { ok: false, reason: 'not_found' };

  const attemptOne = toggleTaskInMarkdown(doc.content, target, nextChecked);
  if (!attemptOne.ok) return { ok: false, reason: attemptOne.reason };
  if (!attemptOne.changed) return { ok: true, note: doc };

  const editOne = await client.edit({
    id: noteId,
    content: attemptOne.content,
    expectedRevision: doc.revision,
  });

  if (editOne.kind === 'updated') return { ok: true, note: editOne.note };
  if (editOne.kind === 'not_found') return { ok: false, reason: 'not_found' };

  // Conflict: relocate in the authoritative current document and retry once.
  const latest = editOne.current ?? (await client.read(noteId));
  if (!latest) return { ok: false, reason: 'not_found' };

  const attemptTwo = toggleTaskInMarkdown(latest.content, target, nextChecked);
  if (!attemptTwo.ok) return { ok: false, reason: attemptTwo.reason };
  if (!attemptTwo.changed) return { ok: true, note: latest };

  const editTwo = await client.edit({
    id: noteId,
    content: attemptTwo.content,
    expectedRevision: latest.revision,
  });

  if (editTwo.kind === 'updated') return { ok: true, note: editTwo.note };
  if (editTwo.kind === 'not_found') return { ok: false, reason: 'not_found' };
  return { ok: false, reason: 'conflict' };
}

/**
 * Update a task note's frontmatter `status` (default `done`) with optimistic concurrency
 * and one automatic conflict retry.
 */
export async function markNoteStatusWithRetry(
  client: Pick<DailyNoteClient, 'read' | 'edit'>,
  noteId: string,
  nextStatus = 'done',
): Promise<TaskMutationResult> {
  const doc = await client.read(noteId);
  if (!doc) return { ok: false, reason: 'not_found' };

  const nextContent = updateFrontmatterStatusSafe(doc.content, nextStatus);
  if (nextContent === doc.content) return { ok: true, note: doc };

  const editOne = await client.edit({
    id: noteId,
    content: nextContent,
    expectedRevision: doc.revision,
  });

  if (editOne.kind === 'updated') return { ok: true, note: editOne.note };
  if (editOne.kind === 'not_found') return { ok: false, reason: 'not_found' };

  const latest = editOne.current ?? (await client.read(noteId));
  if (!latest) return { ok: false, reason: 'not_found' };

  const retryContent = updateFrontmatterStatusSafe(latest.content, nextStatus);
  if (retryContent === latest.content) return { ok: true, note: latest };

  const editTwo = await client.edit({
    id: noteId,
    content: retryContent,
    expectedRevision: latest.revision,
  });

  if (editTwo.kind === 'updated') return { ok: true, note: editTwo.note };
  if (editTwo.kind === 'not_found') return { ok: false, reason: 'not_found' };
  return { ok: false, reason: 'conflict' };
}

// ---------------------------------------------------------------------------
// Dual-source aggregation, filtering, and sorting
// ---------------------------------------------------------------------------

const TASK_STATUS_ALIASES: Readonly<Record<string, string>> = {
  todo: 'todo',
  'to do': 'todo',
  'to-do': 'todo',
  'in-progress': 'in-progress',
  'in progress': 'in-progress',
  in_progress: 'in-progress',
  doing: 'in-progress',
  done: 'done',
  complete: 'done',
  completed: 'done',
  idea: 'idea',
  draft: 'draft',
  active: 'active',
  archive: 'archived',
  archived: 'archived',
};

const PRIORITY_ALIASES: Readonly<Record<string, string>> = {
  p0: 'p0',
  urgent: 'urgent',
  critical: 'critical',
  p1: 'p1',
  high: 'high',
  p2: 'p2',
  medium: 'medium',
  med: 'medium',
  normal: 'medium',
  p3: 'p3',
  low: 'low',
};

const PRIORITY_RANK: Readonly<Record<string, number>> = {
  p0: 0,
  urgent: 1,
  critical: 1,
  p1: 2,
  high: 2,
  p2: 3,
  medium: 3,
  p3: 4,
  low: 4,
};

export function normalizeTaskNoteStatus(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const cleaned = raw
    .trim()
    .replace(/^["']|["']$/g, '')
    .trim()
    .replace(/\s+/g, ' ');
  if (!cleaned) return null;
  const lower = cleaned.toLowerCase();
  return TASK_STATUS_ALIASES[lower] ?? lower;
}

export function isOpenTaskNoteStatus(
  raw: string | null | undefined,
): raw is 'todo' | 'in-progress' {
  const norm = normalizeTaskNoteStatus(raw);
  return norm === 'todo' || norm === 'in-progress';
}

export function normalizePriorityToken(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const cleaned = raw
    .trim()
    .replace(/^["']|["']$/g, '')
    .trim();
  if (!cleaned) return null;
  const lower = cleaned.toLowerCase();
  return PRIORITY_ALIASES[lower] ?? lower;
}

export function priorityRankOf(raw: string | null | undefined): number {
  const norm = normalizePriorityToken(raw);
  if (!norm) return 99;
  return PRIORITY_RANK[norm] ?? 50;
}

export function formatPriorityBadgeToken(raw: string | null | undefined): string | null {
  const norm = normalizePriorityToken(raw);
  if (!norm) return null;
  if (/^p\d+$/i.test(norm)) return norm.toUpperCase();
  return norm;
}

export function normalizeTagToken(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const cleaned = raw
    .trim()
    .replace(/^["']|["']$/g, '')
    .replace(/^#+/, '')
    .trim();
  return cleaned || null;
}

function matchesPriorityAndTag(
  note: { readonly priority?: string | null; readonly tags: readonly string[] },
  filter: DualTaskFilter,
): boolean {
  if (filter.priority) {
    const wanted = normalizePriorityToken(filter.priority);
    if (wanted && normalizePriorityToken(note.priority) !== wanted) return false;
  }
  if (filter.tag) {
    const wanted = normalizeTagToken(filter.tag)?.toLowerCase();
    if (wanted) {
      const matched = note.tags.some((tag) => normalizeTagToken(tag)?.toLowerCase() === wanted);
      if (!matched) return false;
    }
  }
  return true;
}

function matchesQueryTokens(haystacks: readonly string[], query: string): boolean {
  const tokens = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return true;
  const joined = haystacks.join(' ').toLowerCase();
  return tokens.every((token) => joined.includes(token));
}

/**
 * Aggregate checkbox tasks (grouped into Today vs Other Notes) and task-status notes
 * (`status === 'todo' || status === 'in-progress'`) with filtering and deterministic ordering.
 */
export function buildDualTaskGroups(
  notes: readonly TaskSourceNote[],
  tasksByNoteId: ReadonlyMap<string, readonly ParsedMarkdownTask[]>,
  filter: DualTaskFilter = {},
  now: Date | string = new Date(),
): DualTaskGroups {
  const todayNoteId = dailyNoteIdForDate(now);
  const completion: TaskCompletionFilter = filter.completion ?? 'open';
  const query = filter.query?.trim() ?? '';

  let openCheckboxCount = 0;
  let completedCheckboxCount = 0;
  let taskNotesCount = 0;

  const todayTasks: AggregatedCheckboxTask[] = [];
  const otherTasks: AggregatedCheckboxTask[] = [];
  const taskNotes: AggregatedNoteTask[] = [];

  for (const note of notes) {
    const isToday = note.id === todayNoteId;
    const normalizedStatus = normalizeTaskNoteStatus(note.status);
    const metaMatches = matchesPriorityAndTag(note, filter);

    const parsed = tasksByNoteId.get(note.id) ?? [];
    for (const task of parsed) {
      if (task.checked) completedCheckboxCount += 1;
      else openCheckboxCount += 1;

      if (!metaMatches) continue;
      if (completion === 'open' && task.checked) continue;
      if (completion === 'done' && !task.checked) continue;
      if (query && !matchesQueryTokens([task.text, note.title, note.id, ...note.tags], query)) {
        continue;
      }

      const item: AggregatedCheckboxTask = {
        kind: 'checkbox',
        key: `${note.id}:${task.lineIndex}:${task.occurrenceIndex}`,
        noteId: note.id,
        noteTitle: note.title,
        noteUri: note.uri,
        noteRevision: note.revision,
        noteUpdatedAt: note.updatedAt,
        noteStatus: normalizedStatus,
        notePriority: note.priority ?? null,
        noteTags: note.tags,
        isToday,
        lineIndex: task.lineIndex,
        occurrenceIndex: task.occurrenceIndex,
        rawLine: task.rawLine,
        indent: task.indent,
        depth: task.depth,
        marker: task.marker,
        checked: task.checked,
        text: task.text,
      };
      if (isToday) todayTasks.push(item);
      else otherTasks.push(item);
    }

    if (normalizedStatus === 'todo' || normalizedStatus === 'in-progress') {
      taskNotesCount += 1;
      if (completion !== 'done' && metaMatches) {
        if (
          !query ||
          matchesQueryTokens([note.title, note.id, normalizedStatus, ...note.tags], query)
        ) {
          taskNotes.push({
            kind: 'note',
            key: `note:${note.id}`,
            noteId: note.id,
            title: note.title,
            uri: note.uri,
            revision: note.revision,
            updatedAt: note.updatedAt,
            status: normalizedStatus,
            priority: note.priority ?? null,
            tags: note.tags,
            isToday,
          });
        }
      }
    }
  }

  todayTasks.sort((a, b) => a.lineIndex - b.lineIndex);

  otherTasks.sort((a, b) => {
    const priDiff = priorityRankOf(a.notePriority) - priorityRankOf(b.notePriority);
    if (priDiff !== 0) return priDiff;
    if (b.noteUpdatedAt !== a.noteUpdatedAt) return b.noteUpdatedAt - a.noteUpdatedAt;
    const idDiff = a.noteId.localeCompare(b.noteId);
    if (idDiff !== 0) return idDiff;
    return a.lineIndex - b.lineIndex;
  });

  taskNotes.sort((a, b) => {
    if (a.isToday !== b.isToday) return a.isToday ? -1 : 1;
    if (a.status !== b.status) return a.status === 'in-progress' ? -1 : 1;
    const priDiff = priorityRankOf(a.priority) - priorityRankOf(b.priority);
    if (priDiff !== 0) return priDiff;
    if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
    return a.title.localeCompare(b.title);
  });

  return {
    todayNoteId,
    todayTasks,
    otherTasks,
    taskNotes,
    openCheckboxCount,
    completedCheckboxCount,
    taskNotesCount,
    totalOpenCount: openCheckboxCount + taskNotesCount,
  };
}

// ---------------------------------------------------------------------------
// Incremental revision-keyed cache + bounded-concurrency sync
// ---------------------------------------------------------------------------

export interface CachedNoteTasks {
  readonly revision: string;
  readonly tasks: readonly ParsedMarkdownTask[];
}

export interface NoteTaskSyncOptions {
  readonly concurrency?: number;
  readonly knownContent?: (id: string, revision: string) => string | undefined;
}

export interface NoteTaskIndex {
  get(id: string): CachedNoteTasks | undefined;
  snapshot(): ReadonlyMap<string, readonly ParsedMarkdownTask[]>;
  updateFromContent(id: string, revision: string, content: string): readonly ParsedMarkdownTask[];
  invalidate(ids: readonly string[]): boolean;
  remove(id: string): boolean;
  move(fromId: string, toId: string, revision?: string): boolean;
  clear(): void;
  syncNotes(
    notes: readonly Pick<TaskSourceNote, 'id' | 'revision'>[],
    readNote: (
      id: string,
    ) => Promise<{ readonly revision: string; readonly content: string } | null>,
    options?: NoteTaskSyncOptions,
  ): Promise<{ readonly changed: boolean; readonly fetchedCount: number }>;
}

/**
 * Incremental `Map<noteId, { revision, tasks }>` index that skips unchanged revisions,
 * prunes deleted notes, and bounds concurrent `notes.read` calls.
 */
export function createNoteTaskIndex(): NoteTaskIndex {
  const cache = new Map<string, CachedNoteTasks>();
  let generation = 0;

  const snapshot = (): ReadonlyMap<string, readonly ParsedMarkdownTask[]> => {
    const out = new Map<string, readonly ParsedMarkdownTask[]>();
    for (const [id, entry] of cache) {
      out.set(id, entry.tasks);
    }
    return out;
  };

  const updateFromContent = (
    id: string,
    revision: string,
    content: string,
  ): readonly ParsedMarkdownTask[] => {
    const tasks = parseMarkdownTasks(content);
    cache.set(id, { revision, tasks });
    return tasks;
  };

  const invalidate = (ids: readonly string[]): boolean => {
    let changed = false;
    for (const id of ids) {
      if (cache.delete(id)) changed = true;
    }
    if (changed) generation += 1;
    return changed;
  };

  const remove = (id: string): boolean => {
    const deleted = cache.delete(id);
    if (deleted) generation += 1;
    return deleted;
  };

  const move = (fromId: string, toId: string, revision?: string): boolean => {
    const prev = cache.get(fromId);
    const removedFrom = cache.delete(fromId);
    if (prev && (revision === undefined || prev.revision === revision)) {
      cache.set(toId, prev);
      generation += 1;
      return true;
    }
    const removedTo = cache.delete(toId);
    if (removedFrom || removedTo) {
      generation += 1;
      return true;
    }
    return false;
  };

  const clear = () => {
    cache.clear();
    generation += 1;
  };

  const syncNotes = async (
    notes: readonly Pick<TaskSourceNote, 'id' | 'revision'>[],
    readNote: (
      id: string,
    ) => Promise<{ readonly revision: string; readonly content: string } | null>,
    options: NoteTaskSyncOptions = {},
  ): Promise<{ readonly changed: boolean; readonly fetchedCount: number }> => {
    const startGen = generation;
    const activeIds = new Set(notes.map((n) => n.id));
    let changed = false;

    for (const cachedId of [...cache.keys()]) {
      if (!activeIds.has(cachedId)) {
        cache.delete(cachedId);
        changed = true;
      }
    }

    const dirty: Pick<TaskSourceNote, 'id' | 'revision'>[] = [];
    for (const note of notes) {
      const existing = cache.get(note.id);
      if (existing && existing.revision === note.revision) continue;

      const inMemory = options.knownContent?.(note.id, note.revision);
      if (inMemory !== undefined) {
        updateFromContent(note.id, note.revision, inMemory);
        changed = true;
        continue;
      }
      dirty.push(note);
    }

    if (dirty.length === 0) {
      return { changed, fetchedCount: 0 };
    }

    const maxWorkers = Math.max(
      1,
      Math.min(8, Math.floor(options.concurrency ?? DEFAULT_TASK_SCAN_CONCURRENCY), dirty.length),
    );
    let cursor = 0;
    let fetchedCount = 0;

    const worker = async () => {
      while (cursor < dirty.length) {
        const idx = cursor;
        cursor += 1;
        const target = dirty[idx]!;
        try {
          const doc = await readNote(target.id);
          if (generation !== startGen) return;
          fetchedCount += 1;
          if (!doc) {
            if (cache.delete(target.id)) changed = true;
            continue;
          }
          const current = cache.get(target.id);
          if (!current || current.revision !== doc.revision) {
            updateFromContent(target.id, doc.revision, doc.content);
            changed = true;
          }
        } catch {
          // Isolate per-note read errors so one unreadable note never blocks the index.
        }
      }
    };

    await Promise.all(Array.from({ length: maxWorkers }, () => worker()));
    return { changed, fetchedCount };
  };

  return {
    get: (id) => cache.get(id),
    snapshot,
    updateFromContent,
    invalidate,
    remove,
    move,
    clear,
    syncNotes,
  };
}
