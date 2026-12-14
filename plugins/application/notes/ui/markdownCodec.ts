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

/**
 * Lossless Markdown <-> ProseMirror JSON codec for Maka Notes live blocks,
 * YAML frontmatter (inline and multi-line lists), [[WikiLinks]], outline
 * extraction with document positions, and block diff highlights.
 */

export type NoteStatus = 'todo' | 'in-progress' | 'done';

export interface NoteFrontmatterMeta {
  title?: string;
  status: NoteStatus;
  tags: string[];
  priority?: string;
}

export interface VideoMarker {
  time: number;
  label: string;
}

export interface VideoBlockData {
  src: string;
  title?: string;
  poster?: string;
  markers: VideoMarker[];
}

export interface CalloutBlockData {
  tone: 'info' | 'warning' | 'success';
  text: string;
}

export interface CodeRefBlockData {
  path: string;
  startLine?: number;
  endLine?: number;
  label?: string;
}

export interface CanvasStroke {
  color: string;
  width?: number;
  points: [number, number][];
}

export interface CanvasBlockData {
  title?: string;
  strokes: CanvasStroke[];
}

export interface WebEmbedBlockData {
  url: string;
  title?: string;
}

export interface RichDocNode {
  type: string;
  attrs?: Record<string, unknown>;
  content?: RichDocNode[];
  marks?: { type: string; attrs?: Record<string, unknown> }[];
  text?: string;
}

export interface SplitFrontmatterResult {
  frontmatter: string;
  body: string;
}

export interface OutlineHeading {
  level: number;
  text: string;
  index: number;
  /** ProseMirror document position inside the heading so clicking jumps directly to it. */
  pos: number;
}

export interface DiffHighlightRange {
  from: number;
  to: number;
  kind: 'modified' | 'removed';
}

export interface DiffSummary {
  addedLines: number;
  removedLines: number;
  changedBlocks: number;
  highlights: DiffHighlightRange[];
}

const EMPTY_FRONTMATTER_RE = /^---\r?\n(?:---|\.\.\.)(?:\r?\n|$)/;

/**
 * Separate leading YAML frontmatter (closed by top-level `---` or `...`) so ProseMirror
 * never mangles metadata and body horizontal rules are never mistaken for frontmatter boundaries.
 */
export function splitFrontmatter(markdown: string): SplitFrontmatterResult {
  const normalized = markdown.replace(/^\uFEFF/, '');
  const openMatch = /^---(\r?\n)/.exec(normalized);
  if (!openMatch) return { frontmatter: '', body: normalized };

  let pos = openMatch[0].length;
  while (pos <= normalized.length) {
    const nl = normalized.indexOf('\n', pos);
    const lineEnd = nl === -1 ? normalized.length : nl;
    const rawLine = normalized.slice(pos, lineEnd);
    const cleanLine = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine;
    const nextPos = nl === -1 ? normalized.length : nl + 1;
    if (cleanLine === '---' || cleanLine === '...') {
      return {
        frontmatter: normalized.slice(0, nextPos),
        body: normalized.slice(nextPos),
      };
    }
    if (nl === -1) break;
    pos = nextPos;
  }
  return { frontmatter: '', body: normalized };
}

export function joinFrontmatter(frontmatter: string, body: string): string {
  if (!frontmatter) return body;
  const fm = frontmatter.endsWith('\n') ? frontmatter : `${frontmatter}\n`;
  return `${fm}${body}`;
}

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
      return {
        value: valuePart.slice(0, start),
        comment: valuePart.slice(start),
      };
    }
  }
  return { value: valuePart.trimEnd(), comment: '' };
}

function splitYamlFlowListItems(inner: string): string[] {
  const items: string[] = [];
  let start = 0;
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < inner.length; i += 1) {
    const ch = inner[i]!;
    if (inSingle) {
      if (ch === "'") {
        if (inner[i + 1] === "'") i += 1;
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
    if (ch === "'" && isQuoteTokenBoundary(inner, i)) {
      inSingle = true;
      continue;
    }
    if (ch === '"' && isQuoteTokenBoundary(inner, i)) {
      inDouble = true;
      continue;
    }
    if (ch === ',') {
      items.push(inner.slice(start, i));
      start = i + 1;
    }
  }
  items.push(inner.slice(start));
  return items;
}

function formatInlineComment(comment: string): string {
  if (!comment) return '';
  return /^[ \t]/.test(comment) ? comment : ` ${comment}`;
}

function unquoteYamlScalar(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.length >= 2 && trimmed.startsWith('"') && trimmed.endsWith('"')) {
    let out = '';
    for (let i = 1; i < trimmed.length - 1; i += 1) {
      const ch = trimmed[i]!;
      if (ch === '\\' && i + 1 < trimmed.length - 1) {
        const next = trimmed[i + 1]!;
        i += 1;
        if (next === 'n') out += '\n';
        else if (next === 'r') out += '\r';
        else if (next === 't') out += '\t';
        else out += next;
      } else {
        out += ch;
      }
    }
    return out;
  }
  if (trimmed.length >= 2 && trimmed.startsWith("'") && trimmed.endsWith("'")) {
    return trimmed.slice(1, -1).replace(/''/g, "'");
  }
  return trimmed;
}

// YAML 1.2 block scalar header: chomping (+|-) and explicit indent (1-9) may appear in either order.
const YAML_BLOCK_SCALAR_RE = /^[|>](?:[+-][1-9]?|[1-9][+-]?)?$/;
const YAML_NULL_LITERAL_RE = /^(?:null|~)$/i;
const YAML_RESERVED_LITERAL_RE = /^(?:true|false|yes|no|on|off|null|~)$/i;
const YAML_UNSAFE_SCALAR_RE = /[\r\n\t:#\[\]{},&*!|>'"%@`\\]/;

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

interface FrontmatterLine {
  text: string;
  eol: string;
}

function splitPreservingEol(text: string): FrontmatterLine[] {
  if (!text) return [];
  const matches = text.match(/[^\r\n]*(?:\r?\n|$)/g) ?? [];
  const out: FrontmatterLine[] = [];
  for (let i = 0; i < matches.length; i += 1) {
    const chunk = matches[i]!;
    if (i === matches.length - 1 && chunk === '') break;
    const eol = chunk.endsWith('\r\n') ? '\r\n' : chunk.endsWith('\n') ? '\n' : '';
    out.push({ text: eol ? chunk.slice(0, -eol.length) : chunk, eol });
  }
  return out;
}

interface ParsedFrontmatterBlock {
  readonly bom: string;
  readonly eol: string;
  readonly frontmatter: string;
  readonly body: string;
  readonly isEmpty: boolean;
  readonly openEol: string;
  readonly beforeCloseEol: string;
  readonly closeDelim: string;
  readonly afterCloseEol: string;
  readonly lines: FrontmatterLine[];
}

function parseFrontmatterBlock(markdown: string): ParsedFrontmatterBlock {
  const bom = markdown.startsWith('\uFEFF') ? '\uFEFF' : '';
  const withoutBom = bom ? markdown.slice(1) : markdown;
  const eol = withoutBom.includes('\r\n') ? '\r\n' : '\n';
  const { frontmatter, body } = splitFrontmatter(withoutBom);
  if (!frontmatter) {
    return {
      bom,
      eol,
      frontmatter: '',
      body,
      isEmpty: false,
      openEol: eol,
      beforeCloseEol: eol,
      closeDelim: '---',
      afterCloseEol: eol,
      lines: [],
    };
  }
  if (EMPTY_FRONTMATTER_RE.test(frontmatter)) {
    const m = /^---(\r?\n)(---|\.\.\.)(\r?\n?)$/.exec(frontmatter);
    const openEol = m?.[1] ?? eol;
    const closeDelim = m?.[2] ?? '---';
    const afterCloseEol = m?.[3] || (body ? openEol : '');
    return {
      bom,
      eol,
      frontmatter,
      body,
      isEmpty: true,
      openEol,
      beforeCloseEol: openEol,
      closeDelim,
      afterCloseEol,
      lines: [],
    };
  }
  const openMatch = /^---(\r?\n)/.exec(frontmatter);
  const closeMatch = /(\r?\n)(---|\.\.\.)(\r?\n?)$/.exec(frontmatter);
  if (!openMatch || !closeMatch) {
    return {
      bom,
      eol,
      frontmatter: '',
      body: withoutBom,
      isEmpty: false,
      openEol: eol,
      beforeCloseEol: eol,
      closeDelim: '---',
      afterCloseEol: eol,
      lines: [],
    };
  }
  const inner = frontmatter.slice(openMatch[0].length, closeMatch.index);
  return {
    bom,
    eol,
    frontmatter,
    body,
    isEmpty: false,
    openEol: openMatch[1]!,
    beforeCloseEol: closeMatch[1]!,
    closeDelim: closeMatch[2]!,
    afterCloseEol: closeMatch[3]!,
    lines: splitPreservingEol(inner),
  };
}

/**
 * Scan a quoted YAML scalar starting at `text[0]` (`"` or `'`).
 * Returns the index of the closing quote, or `-1` if the quote continues onto subsequent lines.
 */
function findClosingQuoteIndex(text: string, quote: '"' | "'", startPos = 1): number {
  for (let i = startPos; i < text.length; i += 1) {
    const ch = text[i]!;
    if (quote === '"') {
      if (ch === '\\') {
        i += 1;
        continue;
      }
      if (ch === '"') return i;
    } else {
      if (ch === "'") {
        if (text[i + 1] === "'") {
          i += 1;
          continue;
        }
        return i;
      }
    }
  }
  return -1;
}

interface TopLevelScalarSpan {
  readonly startIdx: number;
  readonly endIdx: number;
  readonly keyName: string;
  readonly comment: string;
  readonly parsedValue: string | null;
}

function findBlockScalarEnd(lines: readonly FrontmatterLine[], startIdx: number): number {
  let endIdx = startIdx;
  let j = startIdx + 1;
  while (j < lines.length) {
    const lineText = lines[j]!.text;
    if (/^[ \t]+\S/.test(lineText)) {
      endIdx = j;
      j += 1;
      continue;
    }
    if (lineText.trim() === '') {
      let look = j + 1;
      while (look < lines.length && lines[look]!.text.trim() === '') look += 1;
      if (look < lines.length && /^[ \t]+\S/.test(lines[look]!.text)) {
        endIdx = look;
        j = look + 1;
        continue;
      }
      break;
    }
    break;
  }
  return endIdx;
}

function findIndentedPlainEnd(lines: readonly FrontmatterLine[], startIdx: number): number {
  let endIdx = startIdx;
  let j = startIdx + 1;
  while (j < lines.length) {
    const lineText = lines[j]!.text;
    if (/^[ \t]+[^#\s]/.test(lineText)) {
      endIdx = j;
      j += 1;
      continue;
    }
    if (lineText.trim() === '') {
      let look = j + 1;
      while (look < lines.length && lines[look]!.text.trim() === '') look += 1;
      if (look < lines.length && /^[ \t]+[^#\s]/.test(lines[look]!.text)) {
        endIdx = look;
        j = look + 1;
        continue;
      }
      break;
    }
    break;
  }
  return endIdx;
}

function parseScalarSpan(
  lines: readonly FrontmatterLine[],
  startIdx: number,
  keyName: string,
  rest: string,
): TopLevelScalarSpan {
  const firstChar = rest[0];
  if (firstChar === '"' || firstChar === "'") {
    const closeOnFirst = findClosingQuoteIndex(rest, firstChar, 1);
    if (closeOnFirst >= 0) {
      const quoted = rest.slice(0, closeOnFirst + 1);
      const afterQuote = rest.slice(closeOnFirst + 1);
      const { comment } = splitYamlInlineComment(afterQuote);
      const parsed = unquoteYamlScalar(quoted).trim();
      return { startIdx, endIdx: startIdx, keyName, comment, parsedValue: parsed || null };
    }
    // Multiline quoted scalar: only consume subsequent lines when a real closing quote exists.
    // If unclosed (malformed YAML), fall back to single-line span so later fields are never deleted.
    let combined = rest;
    let closedAt = -1;
    let comment = '';
    for (let j = startIdx + 1; j < lines.length; j += 1) {
      const nextText = lines[j]!.text;
      // YAML block-mapping multiline scalar continuations must be indented (or blank).
      // Stop immediately on any unindented non-empty line so unclosed quotes never swallow later fields.
      if (nextText.trim() !== '' && !/^[ \t]/.test(nextText)) {
        break;
      }
      const closePos = findClosingQuoteIndex(nextText, firstChar, 0);
      if (closePos >= 0) {
        const piece = nextText.slice(0, closePos + 1).trimStart();
        combined = `${combined} ${piece}`;
        comment = splitYamlInlineComment(nextText.slice(closePos + 1)).comment;
        closedAt = j;
        break;
      }
      combined = `${combined} ${nextText.trim()}`;
    }
    if (closedAt < 0) {
      const stripped = rest.slice(1).trim();
      return { startIdx, endIdx: startIdx, keyName, comment: '', parsedValue: stripped || null };
    }
    const parsed = unquoteYamlScalar(combined).trim();
    return { startIdx, endIdx: closedAt, keyName, comment, parsedValue: parsed || null };
  }

  const { value, comment } = splitYamlInlineComment(rest);

  // Block scalar (|, >, |2-, >2+, |-2, etc.)
  if (YAML_BLOCK_SCALAR_RE.test(value)) {
    const endIdx = findBlockScalarEnd(lines, startIdx);
    if (endIdx === startIdx) {
      return { startIdx, endIdx, keyName, comment, parsedValue: null };
    }
    const parts: string[] = [];
    for (let j = startIdx + 1; j <= endIdx; j += 1) {
      const part = lines[j]!.text.trim();
      if (part) parts.push(part);
    }
    const joined = parts.join(' ').trim();
    return { startIdx, endIdx, keyName, comment, parsedValue: joined || null };
  }

  // Empty value on the key line: may have an indented scalar on following lines,
  // or may simply be empty followed by indented comments (which must NEVER be treated as a value).
  if (value === '') {
    let probe = startIdx + 1;
    while (probe < lines.length) {
      const t = lines[probe]!.text;
      if (t.trim() === '' || /^[ \t]+#/.test(t)) {
        probe += 1;
        continue;
      }
      break;
    }
    if (probe < lines.length && /^[ \t]+[^#\s]/.test(lines[probe]!.text)) {
      const indentedRaw = lines[probe]!.text.trimStart();
      const nested = parseScalarSpan(lines, probe, keyName, indentedRaw);
      return {
        startIdx,
        endIdx: nested.endIdx,
        keyName,
        comment,
        parsedValue: nested.parsedValue,
      };
    }
    return { startIdx, endIdx: startIdx, keyName, comment, parsedValue: null };
  }

  // Plain scalar (possibly spanning indented continuation lines if there was no inline comment).
  const endIdx = comment ? startIdx : findIndentedPlainEnd(lines, startIdx);
  const parts = [value.trim()];
  for (let j = startIdx + 1; j <= endIdx; j += 1) {
    const part = lines[j]!.text.trim();
    if (part) parts.push(part);
  }
  const joined = parts.join(' ').trim();
  const parsedValue = !joined || YAML_NULL_LITERAL_RE.test(joined) ? null : joined;
  return { startIdx, endIdx, keyName, comment, parsedValue };
}

function findTopLevelScalarSpans(
  lines: readonly FrontmatterLine[],
  keyLower: string,
): TopLevelScalarSpan[] {
  const spans: TopLevelScalarSpan[] = [];
  for (let i = 0; i < lines.length; i += 1) {
    const raw = lines[i]!.text;
    if (!raw || raw.startsWith('#') || /^[ \t]/.test(raw)) continue;
    const match = /^([A-Za-z0-9_-]+)[ \t]*:[ \t]*(.*)$/.exec(raw);
    if (!match || match[1]!.toLowerCase() !== keyLower) continue;
    const span = parseScalarSpan(lines, i, match[1]!, match[2] ?? '');
    spans.push(span);
    i = span.endIdx;
  }
  return spans;
}

interface TopLevelTagsSpan {
  readonly startIdx: number;
  readonly endIdx: number;
  readonly keyName: string;
  readonly comment: string;
  readonly tags: string[];
}

function findTopLevelTagsSpans(lines: readonly FrontmatterLine[]): TopLevelTagsSpan[] {
  const spans: TopLevelTagsSpan[] = [];
  for (let i = 0; i < lines.length; i += 1) {
    const raw = lines[i]!.text;
    if (!raw || raw.startsWith('#') || /^[ \t]/.test(raw)) continue;
    const match = /^(tags)[ \t]*:[ \t]*(.*)$/i.exec(raw);
    if (!match) continue;
    const keyName = match[1]!;
    const { value, comment } = splitYamlInlineComment(match[2] ?? '');
    const tags: string[] = [];
    let endIdx = i;

    if (!value) {
      let j = i + 1;
      while (j < lines.length) {
        const lineText = lines[j]!.text;
        const itemMatch = /^[ \t]*-[ \t]+(.*)$/.exec(lineText);
        if (itemMatch) {
          const itemVal = splitYamlInlineComment(itemMatch[1] ?? '').value;
          const clean = unquoteYamlScalar(itemVal).trim();
          if (clean) tags.push(clean);
          endIdx = j;
          j += 1;
          continue;
        }
        if (lineText.trim() === '') {
          let look = j + 1;
          while (look < lines.length && lines[look]!.text.trim() === '') look += 1;
          if (look < lines.length && /^[ \t]*-[ \t]+/.test(lines[look]!.text)) {
            j += 1;
            continue;
          }
          break;
        }
        break;
      }
    } else if (value.startsWith('[') && value.endsWith(']')) {
      for (const part of splitYamlFlowListItems(value.slice(1, -1))) {
        const clean = unquoteYamlScalar(part).trim();
        if (clean) tags.push(clean);
      }
    } else {
      const trimmedVal = value.trim();
      const wasQuoted =
        trimmedVal.length >= 2 &&
        ((trimmedVal.startsWith('"') && trimmedVal.endsWith('"')) ||
          (trimmedVal.startsWith("'") && trimmedVal.endsWith("'")));
      if (wasQuoted || !YAML_NULL_LITERAL_RE.test(trimmedVal)) {
        const clean = unquoteYamlScalar(trimmedVal).trim();
        if (clean) tags.push(clean);
      }
    }

    spans.push({ startIdx: i, endIdx, keyName, comment, tags });
    i = endIdx;
  }
  return spans;
}

function updateFrontmatterTopLevelScalar(
  markdown: string,
  keyLower: string,
  nextValue: string | null,
): string {
  const block = parseFrontmatterBlock(markdown);
  const clean = nextValue === null ? null : nextValue.trim() || null;

  if (!block.frontmatter) {
    if (clean === null) return markdown;
    const rendered = formatYamlScalar(clean);
    if (!block.body) {
      return `${block.bom}---${block.eol}${keyLower}: ${rendered}${block.eol}---${block.eol}`;
    }
    if (block.body.startsWith('\r\n') || block.body.startsWith('\n')) {
      return `${block.bom}---${block.eol}${keyLower}: ${rendered}${block.eol}---${block.eol}${block.body}`;
    }
    return `${block.bom}---${block.eol}${keyLower}: ${rendered}${block.eol}---${block.eol}${block.eol}${block.body}`;
  }

  if (block.isEmpty) {
    if (clean === null) return markdown;
    return `${block.bom}---${block.openEol}${keyLower}: ${formatYamlScalar(clean)}${block.openEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
  }

  const spans = findTopLevelScalarSpans(block.lines, keyLower);
  if (spans.length > 0) {
    const lastSpan = spans[spans.length - 1]!;
    const dropSet = new Set<number>();
    for (const span of spans) {
      if (clean !== null && span === lastSpan) continue;
      for (let idx = span.startIdx; idx <= span.endIdx; idx += 1) dropSet.add(idx);
    }

    const nextLines: FrontmatterLine[] = [];
    for (let i = 0; i < block.lines.length; i += 1) {
      if (dropSet.has(i)) continue;
      if (clean !== null && i === lastSpan.startIdx) {
        nextLines.push({
          text: `${lastSpan.keyName}: ${formatYamlScalar(clean)}${formatInlineComment(lastSpan.comment)}`,
          eol: block.lines[lastSpan.endIdx]!.eol,
        });
        i = lastSpan.endIdx;
        continue;
      }
      nextLines.push({ ...block.lines[i]! });
    }

    if (nextLines.length === 0) {
      return `${block.bom}---${block.openEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
    }
    nextLines[nextLines.length - 1] = {
      text: nextLines[nextLines.length - 1]!.text,
      eol: '',
    };
    const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
    return `${block.bom}---${block.openEol}${rebuilt}${block.beforeCloseEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
  }

  if (clean === null) return markdown;
  const nextLines = block.lines.map((l) => ({ ...l }));
  if (nextLines.length > 0 && !nextLines[nextLines.length - 1]!.eol) {
    nextLines[nextLines.length - 1]!.eol = block.openEol;
  }
  nextLines.push({ text: `${keyLower}: ${formatYamlScalar(clean)}`, eol: '' });
  const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
  return `${block.bom}---${block.openEol}${rebuilt}${block.beforeCloseEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
}

/** Parse status, tags (both inline `[a, b]` and multi-line YAML lists), and priority from YAML frontmatter. */
export function parseFrontmatterMeta(markdown: string): NoteFrontmatterMeta {
  const block = parseFrontmatterBlock(markdown);
  const meta: NoteFrontmatterMeta = { status: 'todo', tags: [] };
  if (!block.frontmatter || block.isEmpty) return meta;

  const titleSpans = findTopLevelScalarSpans(block.lines, 'title');
  const lastTitle = titleSpans[titleSpans.length - 1]?.parsedValue;
  if (lastTitle) meta.title = lastTitle;

  const statusSpans = findTopLevelScalarSpans(block.lines, 'status');
  const lastStatus = statusSpans[statusSpans.length - 1]?.parsedValue;
  if (lastStatus) {
    const lower = lastStatus.toLowerCase();
    if (lower === 'done' || lower === 'completed' || lower === 'complete') meta.status = 'done';
    else if (
      lower === 'in-progress' ||
      lower === 'in_progress' ||
      lower === 'in progress' ||
      lower === 'doing' ||
      lower === 'active'
    ) {
      meta.status = 'in-progress';
    } else {
      meta.status = 'todo';
    }
  }

  const prioritySpans = findTopLevelScalarSpans(block.lines, 'priority');
  const lastPriority = prioritySpans[prioritySpans.length - 1]?.parsedValue;
  if (lastPriority) meta.priority = lastPriority;

  for (const tagSpan of findTopLevelTagsSpans(block.lines)) {
    meta.tags.push(...tagSpan.tags);
  }
  return meta;
}

/**
 * Extract the exact raw top-level `status` string from YAML frontmatter (or `null` when absent/null).
 * Matches Rust/YAML last-wins semantics for duplicate keys, skips comments and nested keys,
 * and handles `---` / `...` delimiters, block scalars (`|2-`, `>2+`), and multiline scalars.
 */
export function extractFrontmatterStatus(markdown: string): string | null {
  const block = parseFrontmatterBlock(markdown);
  if (!block.frontmatter || block.isEmpty) return null;
  const spans = findTopLevelScalarSpans(block.lines, 'status');
  if (spans.length === 0) return null;
  return spans[spans.length - 1]!.parsedValue;
}

/**
 * Update, insert, or clear top-level `status:` inside YAML frontmatter without disturbing
 * the body, other frontmatter fields, comments, indentation, `---`/`...` delimiters, BOM, or CRLF.
 */
export function updateFrontmatterStatus(markdown: string, nextStatus: string | null): string {
  return updateFrontmatterTopLevelScalar(markdown, 'status', nextStatus);
}

/** Update, insert, or clear top-level `priority:` inside YAML frontmatter. */
export function updateFrontmatterPriority(markdown: string, nextPriority: string | null): string {
  return updateFrontmatterTopLevelScalar(markdown, 'priority', nextPriority);
}

/** Update or insert top-level inline YAML `tags: [...]` inside frontmatter. */
export function updateFrontmatterTags(markdown: string, nextTags: readonly string[]): string {
  const block = parseFrontmatterBlock(markdown);
  const unique = [...new Set(nextTags.map((t) => t.trim()).filter(Boolean))];
  const rendered = `tags: [${unique.map((t) => formatYamlScalar(t)).join(', ')}]`;

  if (!block.frontmatter) {
    if (unique.length === 0) return markdown;
    if (!block.body) return `${block.bom}---${block.eol}${rendered}${block.eol}---${block.eol}`;
    if (block.body.startsWith('\r\n') || block.body.startsWith('\n')) {
      return `${block.bom}---${block.eol}${rendered}${block.eol}---${block.eol}${block.body}`;
    }
    return `${block.bom}---${block.eol}${rendered}${block.eol}---${block.eol}${block.eol}${block.body}`;
  }

  if (block.isEmpty) {
    if (unique.length === 0) return markdown;
    return `${block.bom}---${block.openEol}${rendered}${block.openEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
  }

  const spans = findTopLevelTagsSpans(block.lines);
  if (spans.length > 0) {
    const lastSpan = spans[spans.length - 1]!;
    const dropSet = new Set<number>();
    for (const span of spans) {
      if (unique.length > 0 && span === lastSpan) continue;
      for (let idx = span.startIdx; idx <= span.endIdx; idx += 1) dropSet.add(idx);
    }

    const nextLines: FrontmatterLine[] = [];
    for (let i = 0; i < block.lines.length; i += 1) {
      if (dropSet.has(i)) continue;
      if (unique.length > 0 && i === lastSpan.startIdx) {
        nextLines.push({
          text: `${lastSpan.keyName}: [${unique.map((t) => formatYamlScalar(t)).join(', ')}]${formatInlineComment(lastSpan.comment)}`,
          eol: block.lines[lastSpan.endIdx]!.eol,
        });
        i = lastSpan.endIdx;
        continue;
      }
      nextLines.push({ ...block.lines[i]! });
    }

    if (nextLines.length === 0) {
      return `${block.bom}---${block.openEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
    }
    nextLines[nextLines.length - 1] = {
      text: nextLines[nextLines.length - 1]!.text,
      eol: '',
    };
    const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
    return `${block.bom}---${block.openEol}${rebuilt}${block.beforeCloseEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
  }

  if (unique.length === 0) return markdown;
  const nextLines = block.lines.map((l) => ({ ...l }));
  if (nextLines.length > 0 && !nextLines[nextLines.length - 1]!.eol) {
    nextLines[nextLines.length - 1]!.eol = block.openEol;
  }
  nextLines.push({ text: rendered, eol: '' });
  const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
  return `${block.bom}---${block.openEol}${rebuilt}${block.beforeCloseEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
}

/** Extract all unique [[WikiLink]] target names from a Markdown document (skipping fenced blocks). */
export function extractWikiLinks(markdown: string): string[] {
  const { body } = splitFrontmatter(markdown);
  const found = new Set<string>();
  let inFence = false;
  for (const line of body.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (trimmed.startsWith('```') || trimmed.startsWith('~~~')) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    const re = /\[\[([^\]|\r\n]+?)(?:\|[^\]\r\n]+?)?\]\]/g;
    let match: RegExpExecArray | null;
    while ((match = re.exec(line)) !== null) {
      const target = match[1].trim();
      if (target) found.add(target);
    }
  }
  return [...found];
}

/** Derive display title from frontmatter title, first heading, or first non-fence text line. */
export function extractDocumentTitle(markdown: string, fallback = 'Untitled'): string {
  const meta = parseFrontmatterMeta(markdown);
  if (meta.title) return meta.title;
  const { body } = splitFrontmatter(markdown);
  let inFence = false;
  let firstPlain = '';
  for (const rawLine of body.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (line.startsWith('```') || line.startsWith('~~~')) {
      inFence = !inFence;
      continue;
    }
    if (inFence || !line) continue;
    const heading = /^#{1,6}\s+(.+)$/.exec(line);
    if (heading) return heading[1].trim().slice(0, 80);
    if (!firstPlain) firstPlain = line.slice(0, 80);
  }
  return firstPlain || fallback;
}

export function formatTimestamp(seconds: number): string {
  const safe = Math.max(0, Math.floor(Number.isFinite(seconds) ? seconds : 0));
  const hrs = Math.floor(safe / 3600);
  const mins = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return hrs > 0 ? `${hrs}:${pad(mins)}:${pad(secs)}` : `${pad(mins)}:${pad(secs)}`;
}

function safeJsonParse<T>(raw: string): T | null {
  try {
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

function nodeText(node: RichDocNode): string {
  if (typeof node.text === 'string') return node.text;
  if (!Array.isArray(node.content)) return '';
  return node.content.map(nodeText).join('');
}

function nodeSize(node: RichDocNode): number {
  if (node.type === 'text') return typeof node.text === 'string' ? node.text.length : 0;
  if (
    node.type === 'hardBreak' ||
    node.type === 'horizontalRule' ||
    node.type === 'image' ||
    node.type.startsWith('maka')
  ) {
    return 1;
  }
  const inner = Array.isArray(node.content)
    ? node.content.reduce((sum, child) => sum + nodeSize(child), 0)
    : 0;
  return node.type === 'doc' ? inner : inner + 2;
}

/**
 * Lift standalone top-level `$$ ... $$` display-math blocks into temporary
 * `maka-math-dollar` fences BEFORE GFM parsing so TeX backslashes are preserved
 * verbatim and inline code like `\`$$x$$\`` or list items like `- $$x$$` are
 * never misparsed as display math blocks.
 */
export function preprocessDisplayMathMarkdown(markdown: string): string {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n');
  const out: string[] = [];
  let inFence: { ch: string; len: number } | null = null;
  let i = 0;

  while (i < lines.length) {
    const line = lines[i]!;
    const trimmed = line.trim();

    if (inFence) {
      out.push(line);
      const closeRe = new RegExp(`^ {0,3}${inFence.ch}{${inFence.len},}[ \\t]*$`);
      if (closeRe.test(line)) inFence = null;
      i += 1;
      continue;
    }

    const fenceMatch = line.match(/^ {0,3}(`{3,}|~{3,})/);
    if (fenceMatch) {
      const marker = fenceMatch[1]!;
      inFence = { ch: marker[0]!, len: marker.length };
      out.push(line);
      i += 1;
      continue;
    }

    // Only column-0 standalone $$ blocks — indented $$ inside list items stays inside its container.
    if (line.startsWith('$$')) {
      const single = trimmed.match(/^\$\$(.+?)\$\$$/);
      if (single && single[1]!.trim().length > 0 && !single[1]!.includes('$$')) {
        out.push('```maka-math-dollar');
        out.push(single[1]!.trim());
        out.push('```');
        i += 1;
        continue;
      }
      if (trimmed === '$$') {
        let closeIdx = -1;
        for (let j = i + 1; j < lines.length; j += 1) {
          if (lines[j]!.trim() === '$$') {
            closeIdx = j;
            break;
          }
        }
        if (closeIdx > i) {
          const body = lines
            .slice(i + 1, closeIdx)
            .join('\n')
            .trim();
          if (body.length > 0) {
            out.push('```maka-math-dollar');
            out.push(body);
            out.push('```');
            i = closeIdx + 1;
            continue;
          }
        }
      }
    }

    out.push(line);
    i += 1;
  }

  return out.join('\n');
}

export function hydrateLiveBlocks(doc: RichDocNode): RichDocNode {
  if (!Array.isArray(doc.content)) return doc;
  const parentType = doc.type;
  const content = doc.content.map((node, idx): RichDocNode => {
    const isListLead = (parentType === 'listItem' || parentType === 'taskItem') && idx === 0;
    if (node.type === 'codeBlock' && !isListLead) {
      const lang = String(node.attrs?.language ?? '')
        .trim()
        .toLowerCase();
      const raw = nodeText(node).trim();

      if (lang === 'maka-video') {
        const parsed = safeJsonParse<Partial<VideoBlockData>>(raw);
        if (parsed && typeof parsed.src === 'string') {
          const markers = Array.isArray(parsed.markers)
            ? parsed.markers
                .filter(
                  (m): m is VideoMarker =>
                    Boolean(m) && typeof m.time === 'number' && typeof m.label === 'string',
                )
                .sort((a, b) => a.time - b.time)
            : [];
          return {
            type: 'makaVideo',
            attrs: {
              src: parsed.src,
              title: typeof parsed.title === 'string' ? parsed.title : '',
              poster: typeof parsed.poster === 'string' ? parsed.poster : '',
              markersJson: JSON.stringify(markers),
            },
          };
        }
      }

      if (lang === 'maka-spec') {
        return {
          type: 'makaSpec',
          attrs: { source: raw || '{}' },
        };
      }

      if (lang === 'maka-callout') {
        const parsed = safeJsonParse<{ tone?: string; text?: string }>(raw);
        if (parsed && typeof parsed.text === 'string') {
          const tone: CalloutBlockData['tone'] =
            parsed.tone === 'warning' || parsed.tone === 'warn'
              ? 'warning'
              : parsed.tone === 'success'
                ? 'success'
                : 'info';
          return {
            type: 'makaCallout',
            attrs: { tone, text: parsed.text },
          };
        }
      }

      if (lang === 'maka-code-ref') {
        const parsed = safeJsonParse<Partial<CodeRefBlockData>>(raw);
        if (parsed && typeof parsed.path === 'string') {
          return {
            type: 'makaCodeRef',
            attrs: {
              path: parsed.path,
              startLine: typeof parsed.startLine === 'number' ? parsed.startLine : 1,
              endLine: typeof parsed.endLine === 'number' ? parsed.endLine : 40,
              label: typeof parsed.label === 'string' ? parsed.label : '',
            },
          };
        }
      }

      if (lang === 'maka-canvas') {
        const parsed = safeJsonParse<Partial<CanvasBlockData>>(raw);
        const strokes = Array.isArray(parsed?.strokes) ? parsed.strokes : [];
        return {
          type: 'makaCanvas',
          attrs: {
            title: typeof parsed?.title === 'string' ? parsed.title : '',
            strokesJson: JSON.stringify(strokes),
          },
        };
      }

      if (lang === 'maka-web') {
        const parsed = safeJsonParse<Partial<WebEmbedBlockData>>(raw);
        if (parsed && typeof parsed.url === 'string') {
          return {
            type: 'makaWeb',
            attrs: {
              url: parsed.url,
              title: typeof parsed.title === 'string' ? parsed.title : '',
            },
          };
        }
      }

      if (lang === 'mermaid') {
        return {
          type: 'makaMermaid',
          attrs: { source: raw },
        };
      }

      if (lang === 'maka-math-dollar') {
        return {
          type: 'makaMath',
          attrs: { source: raw, delimiter: 'dollar' },
        };
      }

      if (lang === 'math' || lang === 'latex' || lang === 'tex') {
        return {
          type: 'makaMath',
          attrs: { source: raw, delimiter: 'fence' },
        };
      }
    }

    if (Array.isArray(node.content)) {
      return { ...node, content: hydrateLiveBlocks(node).content };
    }
    return node;
  });
  return { ...doc, content };
}

export function dehydrateLiveBlocks(doc: RichDocNode): RichDocNode {
  if (!Array.isArray(doc.content)) return doc;
  const content = doc.content.map((node): RichDocNode => {
    if (node.type === 'makaVideo') {
      const markers = safeJsonParse<VideoMarker[]>(String(node.attrs?.markersJson ?? '[]')) ?? [];
      const payload: Record<string, unknown> = {
        src: String(node.attrs?.src ?? ''),
      };
      if (node.attrs?.title) payload.title = String(node.attrs.title);
      if (node.attrs?.poster) payload.poster = String(node.attrs.poster);
      if (markers.length > 0) payload.markers = markers;
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-video' },
        content: [{ type: 'text', text: JSON.stringify(payload, null, 2) }],
      };
    }

    if (node.type === 'makaSpec') {
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-spec' },
        content: [{ type: 'text', text: String(node.attrs?.source ?? '{}') }],
      };
    }

    if (node.type === 'makaCallout') {
      const rawTone = node.attrs?.tone;
      const payload: CalloutBlockData = {
        tone:
          rawTone === 'warning' || rawTone === 'warn'
            ? 'warning'
            : rawTone === 'success'
              ? 'success'
              : 'info',
        text: String(node.attrs?.text ?? ''),
      };
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-callout' },
        content: [{ type: 'text', text: JSON.stringify(payload) }],
      };
    }

    if (node.type === 'makaCodeRef') {
      const payload: CodeRefBlockData = {
        path: String(node.attrs?.path ?? ''),
        ...(typeof node.attrs?.startLine === 'number' ? { startLine: node.attrs.startLine } : {}),
        ...(typeof node.attrs?.endLine === 'number' ? { endLine: node.attrs.endLine } : {}),
        ...(node.attrs?.label ? { label: String(node.attrs.label) } : {}),
      };
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-code-ref' },
        content: [{ type: 'text', text: JSON.stringify(payload) }],
      };
    }

    if (node.type === 'makaCanvas') {
      const strokes = safeJsonParse<CanvasStroke[]>(String(node.attrs?.strokesJson ?? '[]')) ?? [];
      const payload: CanvasBlockData = {
        ...(node.attrs?.title ? { title: String(node.attrs.title) } : {}),
        strokes,
      };
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-canvas' },
        content: [{ type: 'text', text: JSON.stringify(payload) }],
      };
    }

    if (node.type === 'makaWeb') {
      const payload: WebEmbedBlockData = {
        url: String(node.attrs?.url ?? ''),
        ...(node.attrs?.title ? { title: String(node.attrs.title) } : {}),
      };
      return {
        type: 'codeBlock',
        attrs: { language: 'maka-web' },
        content: [{ type: 'text', text: JSON.stringify(payload) }],
      };
    }

    if (node.type === 'makaMermaid') {
      return {
        type: 'codeBlock',
        attrs: { language: 'mermaid' },
        content: [{ type: 'text', text: String(node.attrs?.source ?? '') }],
      };
    }

    if (node.type === 'makaMath') {
      const delim = node.attrs?.delimiter === 'fence' ? 'math' : 'maka-math-dollar';
      return {
        type: 'codeBlock',
        attrs: { language: delim },
        content: [{ type: 'text', text: String(node.attrs?.source ?? '') }],
      };
    }

    if (Array.isArray(node.content)) {
      return { ...node, content: dehydrateLiveBlocks(node).content };
    }
    return node;
  });
  return { ...doc, content };
}

type SpanMark = { key: string; open: string; close: string };

function normalizeSpanMarks(
  marks: readonly { type: string; attrs?: Record<string, unknown> }[] | undefined,
): {
  isCode: boolean;
  spans: SpanMark[];
} {
  let isCode = false;
  let linkHref: string | null = null;
  let bold = false;
  let italic = false;
  let strike = false;
  for (const m of marks ?? []) {
    if (m.type === 'code') isCode = true;
    else if (m.type === 'link') linkHref = String(m.attrs?.href ?? '');
    else if (m.type === 'bold' || m.type === 'strong') bold = true;
    else if (m.type === 'italic' || m.type === 'em') italic = true;
    else if (m.type === 'strike') strike = true;
  }
  // Outermost -> innermost order so nested spans (e.g. link wrapping bold/code) stay valid Markdown.
  const spans: SpanMark[] = [];
  if (linkHref !== null)
    spans.push({ key: `link:${linkHref}`, open: '[', close: `](${linkHref})` });
  if (bold) spans.push({ key: 'bold', open: '**', close: '**' });
  if (italic) spans.push({ key: 'italic', open: '*', close: '*' });
  if (strike) spans.push({ key: 'strike', open: '~~', close: '~~' });
  return { isCode, spans };
}

const WIKILINK_TOKEN_RE = /\[\[[^\[\]\r\n]+\]\]/g;

/**
 * Escapes literal Markdown syntax characters matching nsh-base's markdown writer
 * while preserving explicit [[WikiLink]] tokens verbatim.
 */
function escapeMarkdownChunk(text: string, lineStart: boolean): string {
  let out = '';
  let atLineStart = lineStart;
  for (let i = 0; i < text.length; i += 1) {
    const c = text[i]!;
    if (atLineStart) {
      if (c === '#' || c === '>' || c === '-' || c === '+' || c === '=') {
        out += '\\';
      } else if (c >= '0' && c <= '9') {
        let end = i;
        while (end < text.length && text[end]! >= '0' && text[end]! <= '9') end += 1;
        if (end < text.length && (text[end] === '.' || text[end] === ')')) {
          out += `${text.slice(i, end)}\\${text[end]}`;
          i = end;
          atLineStart = false;
          continue;
        }
      }
    }
    if (
      c === '\\' ||
      c === '*' ||
      c === '_' ||
      c === '`' ||
      c === '[' ||
      c === ']' ||
      c === '<' ||
      c === '~' ||
      c === '|'
    ) {
      out += '\\';
    } else if (c === '&' && i + 1 < text.length && /[A-Za-z0-9#]/.test(text[i + 1]!)) {
      out += '\\';
    } else if (c === '!' && text[i + 1] === '[') {
      out += '\\';
    }
    out += c;
    atLineStart = c === '\n';
  }
  return out;
}

function escapeMarkdownInline(text: string, lineStart: boolean): string {
  WIKILINK_TOKEN_RE.lastIndex = 0;
  let out = '';
  let lastIndex = 0;
  let atLineStart = lineStart;
  let match: RegExpExecArray | null = WIKILINK_TOKEN_RE.exec(text);
  while (match !== null) {
    if (match.index > lastIndex) {
      const chunk = text.slice(lastIndex, match.index);
      out += escapeMarkdownChunk(chunk, atLineStart);
      atLineStart = chunk.endsWith('\n');
    }
    out += match[0];
    atLineStart = false;
    lastIndex = match.index + match[0].length;
    match = WIKILINK_TOKEN_RE.exec(text);
  }
  if (lastIndex < text.length) {
    out += escapeMarkdownChunk(text.slice(lastIndex), atLineStart);
  }
  return out;
}

function serializeInline(nodes: readonly RichDocNode[] | undefined): string {
  if (!Array.isArray(nodes)) return '';
  let out = '';
  let active: SpanMark[] = [];

  const syncSpans = (next: SpanMark[]) => {
    let common = 0;
    while (
      common < active.length &&
      common < next.length &&
      active[common]!.key === next[common]!.key
    ) {
      common += 1;
    }
    for (let i = active.length - 1; i >= common; i--) {
      out += active[i]!.close;
    }
    for (let i = common; i < next.length; i++) {
      out += next[i]!.open;
    }
    active = next;
  };

  for (const node of nodes) {
    if (node.type === 'hardBreak') {
      syncSpans([]);
      out += '  \n';
      continue;
    }
    if (node.type === 'image') {
      syncSpans([]);
      const src = String(node.attrs?.src ?? '');
      const alt = String(node.attrs?.alt ?? '');
      out += `![${alt}](${src})`;
      continue;
    }
    if (node.type !== 'text') {
      syncSpans([]);
      out += serializeInline(node.content);
      continue;
    }
    const { isCode, spans } = normalizeSpanMarks(node.marks);
    syncSpans(spans);
    const raw = node.text ?? '';
    if (isCode) {
      const fence = raw.includes('`') ? '``' : '`';
      out += `${fence}${raw}${fence}`;
    } else {
      out += escapeMarkdownInline(raw, out.length === 0 || out.endsWith('\n'));
    }
  }
  syncSpans([]);
  return out;
}

function serializeTable(node: RichDocNode): string {
  const rows = (node.content ?? []).filter((r) => r.type === 'tableRow');
  if (rows.length === 0) return '';
  const matrix = rows.map((row) =>
    (row.content ?? []).map((cell) =>
      (cell.content ?? [])
        .map((p) => serializeInline(p.content))
        .join(' ')
        .replace(/\\?\|/g, '\\|')
        .trim(),
    ),
  );
  const cols = Math.max(1, ...matrix.map((r) => r.length));
  const padRow = (r: string[]) =>
    `| ${Array.from({ length: cols }, (_, i) => r[i] ?? '').join(' | ')} |`;
  const sep = `| ${Array.from({ length: cols }, () => '---').join(' | ')} |`;
  return [padRow(matrix[0] ?? []), sep, ...matrix.slice(1).map(padRow)].join('\n');
}

function serializeBlock(node: RichDocNode, indent = '', inContainer = false): string {
  switch (node.type) {
    case 'paragraph':
      return `${indent}${serializeInline(node.content)}`;
    case 'heading': {
      const level = Math.min(6, Math.max(1, Number(node.attrs?.level ?? 1)));
      return `${indent}${'#'.repeat(level)} ${serializeInline(node.content)}`;
    }
    case 'codeBlock': {
      const lang = String(node.attrs?.language ?? '').trim();
      const raw = nodeText(node);
      const indentLines = (text: string): string =>
        indent.length === 0
          ? text
          : text
              .split('\n')
              .map((line) => (line.length > 0 ? `${indent}${line}` : ''))
              .join('\n');
      if (lang === 'maka-math-dollar' && !inContainer && indent.length === 0) {
        return `$$\n${raw.trim()}\n$$`;
      }
      const effectiveLang = lang === 'maka-math-dollar' ? 'math' : lang;
      const fence = raw.includes('```') ? '````' : '```';
      return `${indent}${fence}${effectiveLang}\n${indentLines(raw)}\n${indent}${fence}`;
    }
    case 'blockquote': {
      const inner = (node.content ?? [])
        .map((child) => serializeBlock(child, '', true))
        .join('\n\n');
      return inner
        .split('\n')
        .map((line) => `${indent}> ${line}`)
        .join('\n');
    }
    case 'bulletList':
      return (node.content ?? [])
        .map((item) => {
          const parts = (item.content ?? []).map((child, idx) =>
            idx === 0 ? serializeBlock(child) : serializeBlock(child, `${indent}  `),
          );
          return `${indent}- ${parts.join('\n')}`;
        })
        .join('\n');
    case 'orderedList': {
      const start = Number(node.attrs?.start ?? 1);
      return (node.content ?? [])
        .map((item, i) => {
          const prefix = `${start + i}. `;
          const childIndent = `${indent}${' '.repeat(prefix.length)}`;
          const parts = (item.content ?? []).map((child, idx) =>
            idx === 0 ? serializeBlock(child) : serializeBlock(child, childIndent),
          );
          return `${indent}${prefix}${parts.join('\n')}`;
        })
        .join('\n');
    }
    case 'taskList':
      return (node.content ?? [])
        .map((item) => {
          const checked = item.attrs?.checked ? 'x' : ' ';
          const parts = (item.content ?? []).map((child, idx) =>
            idx === 0 ? serializeBlock(child) : serializeBlock(child, `${indent}  `),
          );
          return `${indent}- [${checked}] ${parts.join('\n')}`;
        })
        .join('\n');
    case 'horizontalRule':
      return `${indent}---`;
    case 'image': {
      const src = String(node.attrs?.src ?? '');
      const alt = String(node.attrs?.alt ?? '');
      return `${indent}![${alt}](${src})`;
    }
    case 'table':
      return serializeTable(node);
    case 'makaMath': {
      const tex = String(node.attrs?.source ?? '').trim();
      if (node.attrs?.delimiter === 'fence') {
        return `${indent}\`\`\`math
${tex}
${indent}\`\`\``;
      }
      return `${indent}$$
${tex}
${indent}$$`;
    }
    default:
      return (node.content ?? []).map((child) => serializeBlock(child, indent)).join('\n\n');
  }
}

/**
 * Pure, deterministic, zero-FFI ProseMirror JSON -> Markdown serializer.
 * Dehydrates all `maka*` live blocks to fenced Markdown blocks without spawning
 * temporary RichEditor instances.
 */
export function serializeDocToMarkdown(doc: RichDocNode): string {
  const dehydrated = dehydrateLiveBlocks(doc);
  const blocks = (dehydrated.content ?? [])
    .map((child) => serializeBlock(child))
    .filter((block, idx, arr) => block.length > 0 || (idx > 0 && idx < arr.length - 1));
  return blocks.join('\n\n') + (blocks.length > 0 ? '\n' : '');
}

/** Extract heading outline WITH exact ProseMirror cursor positions for click-to-jump navigation. */
export function extractOutline(doc: RichDocNode): OutlineHeading[] {
  const headings: OutlineHeading[] = [];
  if (!Array.isArray(doc.content)) return headings;
  let cursor = 0;
  for (let i = 0; i < doc.content.length; i++) {
    const node = doc.content[i];
    const size = nodeSize(node);
    if (node.type === 'heading') {
      const level = Number(node.attrs?.level ?? 1);
      const text = nodeText(node).trim();
      if (text) {
        headings.push({ level, text, index: i, pos: cursor + 1 });
      }
    }
    cursor += size;
  }
  return headings;
}

export interface TextMatchRange {
  from: number;
  to: number;
}

/**
 * Find exact ProseMirror offsets of all case-insensitive occurrences of `query` inside `doc`.
 * Matches across contiguous inline text nodes (e.g. mixed bold/plain spans) within each textblock
 * while mapping folded UTF-16 indices back to original UTF-16 document offsets (e.g. `İstanbul`)
 * and never bridging across separate paragraphs or inline atom nodes.
 */
export function findTextRangesInDoc(doc: RichDocNode, query: string): TextMatchRange[] {
  const trimmed = query.trim();
  if (!trimmed) return [];
  // Fold query and document runs identically, normalizing Greek final sigma (ς -> σ)
  // so mixed-case searches (e.g. "ΚΌΣΜΟΣ" vs "κόσμος") match while preserving offsets.
  const foldChar = (ch: string): string => ch.toLowerCase().replace(/ς/g, 'σ');
  let needle = '';
  for (const ch of trimmed) needle += foldChar(ch);
  const matches: TextMatchRange[] = [];

  const flushRun = (folded: string, starts: number[], ends: number[]) => {
    if (folded.length < needle.length) return;
    let idx = 0;
    while (idx <= folded.length - needle.length) {
      const hit = folded.indexOf(needle, idx);
      if (hit < 0) break;
      const from = starts[hit]!;
      const to = ends[hit + needle.length - 1]!;
      if (to > from) matches.push({ from, to });
      idx = hit + Math.max(1, needle.length);
    }
  };

  const walk = (node: RichDocNode, pos: number) => {
    if (!Array.isArray(node.content)) return;
    let cursor = node.type === 'doc' ? pos : pos + 1;
    let folded = '';
    const starts: number[] = [];
    const ends: number[] = [];
    for (const child of node.content) {
      if (child.type === 'text') {
        const text = child.text ?? '';
        let offset = cursor;
        for (const ch of text) {
          const origLen = ch.length;
          const lower = foldChar(ch);
          folded += lower;
          for (let k = 0; k < lower.length; k += 1) {
            starts.push(offset);
            ends.push(offset + origLen);
          }
          offset += origLen;
        }
      } else {
        if (folded.length > 0) {
          flushRun(folded, starts, ends);
          folded = '';
          starts.length = 0;
          ends.length = 0;
        }
        walk(child, cursor);
      }
      cursor += nodeSize(child);
    }
    if (folded.length > 0) {
      flushRun(folded, starts, ends);
    }
  };

  walk(doc, 0);
  return matches;
}

export interface DocumentStats {
  words: number;
  chars: number;
}

/** Count words (handling both CJK characters and Latin words) and non-newline characters. */
export function countDocumentStats(doc: RichDocNode): DocumentStats {
  const parts: string[] = [];
  const collect = (node: RichDocNode) => {
    if (node.type === 'text' && node.text) {
      parts.push(node.text);
      return;
    }
    if (Array.isArray(node.content)) {
      for (const child of node.content) collect(child);
      parts.push(' ');
    }
  };
  collect(doc);
  const combined = parts.join('');
  const chars = combined.replace(/\s/g, '').length;
  const cjk = (combined.match(/[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]/g) ?? []).length;
  const latin = combined
    .replace(/[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]/g, ' ')
    .trim()
    .split(/\s+/)
    .filter(Boolean).length;
  return { words: cjk + latin, chars };
}

/**
 * Compute inline block-level diff highlights against an incoming external/Agent revision
 * so `agentReviewPlugin` can paint real decorations right inside the editor.
 */
export function computeIncomingDiffHighlights(
  doc: RichDocNode,
  localMarkdown: string,
  incomingMarkdown: string,
): DiffSummary {
  const localLines = splitFrontmatter(localMarkdown).body.split(/\r?\n/);
  const incomingLines = splitFrontmatter(incomingMarkdown).body.split(/\r?\n/);
  const incomingSet = new Set(incomingLines.map((l) => l.trim()).filter(Boolean));
  const localSet = new Set(localLines.map((l) => l.trim()).filter(Boolean));

  let addedLines = 0;
  for (const line of incomingLines) {
    const t = line.trim();
    if (t && !localSet.has(t)) addedLines++;
  }
  let removedLines = 0;
  for (const line of localLines) {
    const t = line.trim();
    if (t && !incomingSet.has(t)) removedLines++;
  }

  const highlights: DiffHighlightRange[] = [];
  if (Array.isArray(doc.content)) {
    let cursor = 0;
    for (const node of doc.content) {
      const size = nodeSize(node);
      const text = nodeText(node).trim();
      if (text) {
        const lines = text
          .split(/\r?\n/)
          .map((l) => l.trim())
          .filter(Boolean);
        const changed = lines.some((l) => !incomingSet.has(l));
        if (changed && size > 2) {
          highlights.push({
            from: cursor + 1,
            to: cursor + size - 1,
            kind: 'modified',
          });
        }
      }
      cursor += size;
    }
  }

  return {
    addedLines,
    removedLines,
    changedBlocks: highlights.length,
    highlights,
  };
}
